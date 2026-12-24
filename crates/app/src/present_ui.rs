//! Classroom Presentation Mode UI & Overlays (G.1–G.8):
//! - Full-screen present session, USB clicker keys & Black/White blank screen (G.1)
//! - Laser pointer dot & fading trail (G.2)
//! - Spotlight region & Magnifier lens overlays (G.3, G.4)
//! - Temporary & Fading slide ink + Keep/Discard prompt on exit (G.5)
//! - Temporary Whiteboard overlay & export to `.expdf` (G.6)
//! - Curtain reveal overlay (Top/Bottom/Left/Right) + keyboard step reveal (G.7)
//! - Secondary Presenter View window with live current/next slide previews, notes & live elapsed timer (G.8)

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use base64::Engine as _;
use ecclesia_core::edit::Change;
use ecclesia_features::present::{
    ActivePointerTool, ClickerKey, CurtainDirection, CurtainReveal, InkPersistence, LaserMode,
    LaserPointer, MagnifierLens, PresentAction, PresentSession, PresenterNotes, PresenterTimer,
    ScreenBlank, SlideInkLayer, Spotlight, WhiteboardBackground, WhiteboardDeck,
};
use ecclesia_mupdf::{Background, Matrix, PagePoint};
use nsh_base::{PopoverEvent, button, popover, theme};
use nsh_core::JsonValue;
use nsh_core::element::desktop::{OpenChange, open_window};
use nsh_core::file_dialog::{FileFilter, SaveDialog};
use nsh_core::prelude::*;

use crate::annotate::AnnotateState;
use crate::annotate::laser as laser_ui;
use crate::commands::CommandId;
use crate::editing::show_message;
use crate::list_dialog::{card, list_dialog};
use crate::shell::app_menu::dropdown_arrow;
use crate::tabs::{Tone, action_button};

/// Presentation & Classroom session state attached to a pane.
#[derive(Clone, Copy)]
pub(crate) struct PresentState {
    annotate: AnnotateState,
    active: Signal<bool>,
    session: Stored<Option<PresentSession>>,
    doc_path: Signal<Option<PathBuf>>,
    page_count: Signal<usize>,
    current_page: Signal<usize>,
    blank: Signal<ScreenBlank>,
    pointer_tool: Signal<ActivePointerTool>,
    laser: Stored<LaserPointer>,
    spotlight: Stored<Spotlight>,
    magnifier: Stored<MagnifierLens>,
    pointer_pos: Signal<Option<(f32, f32)>>,
    ink_persistence: Signal<InkPersistence>,
    slide_ink: Stored<SlideInkLayer>,
    whiteboard: Stored<WhiteboardDeck>,
    showing_whiteboard: Signal<bool>,
    whiteboard_style: Signal<&'static str>,
    curtain: Stored<CurtainReveal>,
    curtain_active: Signal<bool>,
    curtain_fraction: Signal<f32>,
    curtain_dir: Signal<CurtainDirection>,
    notes: Stored<PresenterNotes>,
    timer: Stored<PresenterTimer>,
    timer_paused: Signal<bool>,
    presenter_open: Signal<bool>,
    keep_prompt_open: Signal<bool>,
}

impl PresentState {
    /// Creates classroom presentation state.
    pub(crate) fn new(annotate: AnnotateState) -> Self {
        Self {
            annotate,
            active: signal(false),
            session: stored(None),
            doc_path: signal(None),
            page_count: signal(0),
            current_page: signal(0),
            blank: signal(ScreenBlank::None),
            pointer_tool: signal(ActivePointerTool::None),
            laser: stored(LaserPointer::default()),
            spotlight: stored(Spotlight::default()),
            magnifier: stored(MagnifierLens::default()),
            pointer_pos: signal(None),
            ink_persistence: signal(InkPersistence::Temporary),
            slide_ink: stored(SlideInkLayer::new()),
            whiteboard: stored(WhiteboardDeck::new()),
            showing_whiteboard: signal(false),
            whiteboard_style: signal("white"),
            curtain: stored(CurtainReveal::default()),
            curtain_active: signal(false),
            curtain_fraction: signal(0.0),
            curtain_dir: signal(CurtainDirection::TopToBottom),
            notes: stored(PresenterNotes::new()),
            timer: stored(PresenterTimer::default()),
            timer_paused: signal(false),
            presenter_open: signal(false),
            keep_prompt_open: signal(false),
        }
    }

    /// Keeps document metadata and active slide index synchronized for Presenter View and clicker navigation.
    pub(crate) fn sync_document(
        self,
        path: Option<PathBuf>,
        page_count: usize,
        current_page: usize,
    ) {
        if untracked(|| self.doc_path.with(|p| *p != path)) {
            self.doc_path.set(path);
        }
        if untracked(|| self.page_count.get()) != page_count {
            self.page_count.set(page_count);
        }
        if untracked(|| self.current_page.get()) != current_page {
            self.current_page.set(current_page);
        }
        self.session.with(|slot| {
            if let Some(sess) = slot.as_mut() {
                if sess.page_count() != page_count.max(1) {
                    *sess = PresentSession::start(page_count.max(1), current_page);
                } else if sess.current_page() != current_page {
                    let _ = sess.go_to(current_page);
                }
            }
        });
    }

    /// Whether presentation state is currently active.
    pub(crate) fn is_active(self) -> bool {
        self.active.get()
    }

    /// Auto-activates presentation state and starts the session timer if not already active.
    fn ensure_active(self) {
        if !untracked(|| self.active.get()) {
            let count = untracked(|| self.page_count.get()).max(1);
            let page = untracked(|| self.current_page.get()).min(count - 1);
            self.session.with(|slot| {
                *slot = Some(PresentSession::start(count, page));
            });
            self.active.set(true);
            self.timer.with(|t| t.start(now_ms()));
            self.timer_paused.set(false);
        }
    }

    /// Starts or refreshes presentation state for a document with `page_count` pages at `start_page` (G.1).
    pub(crate) fn start(self, page_count: usize, start_page: usize) {
        let count = page_count.max(1);
        let page = start_page.min(count - 1);
        let sess = PresentSession::start(count, page);
        self.session.with(|slot| *slot = Some(sess));
        self.page_count.set(page_count);
        self.current_page.set(page);
        self.blank.set(ScreenBlank::None);
        self.active.set(true);
        self.timer.with(|t| t.start(now_ms()));
        self.timer_paused.set(false);
    }

    /// Ends presentation mode; prompts to Keep or Discard any temporary slide ink first (G.5).
    pub(crate) fn end(self) {
        let has_ink = self.slide_ink.with(|layer| layer.total_strokes() > 0);
        if has_ink {
            self.keep_prompt_open.set(true);
            return;
        }
        self.finish_end();
    }

    fn finish_end(self) {
        self.active.set(false);
        self.blank.set(ScreenBlank::None);
        self.pointer_tool.set(ActivePointerTool::None);
        self.ink_persistence.set(InkPersistence::Temporary);
        self.showing_whiteboard.set(false);
        self.curtain_active.set(false);
        self.keep_prompt_open.set(false);
    }

    /// Commits temporary slide ink as standard PDF Ink annotations and ends presentation mode (G.5).
    pub(crate) fn keep_slide_ink(self) {
        let now = now_ms();
        let changes: Vec<Change> = self
            .slide_ink
            .with(|layer| layer.keep_to_changes("EcclesiaPDF", now));
        if !changes.is_empty() {
            self.annotate
                .editing_apply(t!("present.ink.keep_edit"), changes);
        }
        self.finish_end();
    }

    /// Discards temporary slide ink and ends presentation mode (G.5).
    pub(crate) fn discard_slide_ink(self) {
        self.slide_ink.with(SlideInkLayer::discard_all);
        self.finish_end();
    }

    /// Handles a USB clicker / keyboard key in Present mode (G.1, G.7).
    pub(crate) fn handle_key(
        self,
        key: &str,
        goto_page: impl FnOnce(usize),
        exit_present: impl FnOnce(),
    ) -> bool {
        if !untracked(|| self.active.get()) {
            return false;
        }
        // Curtain reveal steps with Up/Down/Left/Right when curtain overlay is active (G.7).
        if untracked(|| self.curtain_active.get()) {
            match key {
                "ArrowDown" | "Down" | "ArrowRight" | "Right" => {
                    let frac = self.curtain.with(|c| {
                        c.step_reveal();
                        c.revealed_fraction()
                    });
                    self.curtain_fraction.set(frac);
                    return true;
                }
                "ArrowUp" | "Up" | "ArrowLeft" | "Left" => {
                    let frac = self.curtain.with(|c| {
                        c.step_hide();
                        c.revealed_fraction()
                    });
                    self.curtain_fraction.set(frac);
                    return true;
                }
                _ => {}
            }
        }
        let Some(ckey) = ClickerKey::from_key_name(key) else {
            return false;
        };
        let action = self.session.with(|slot| {
            slot.as_mut()
                .map_or(PresentAction::NoChange, |s| s.handle_key(ckey))
        });
        match action {
            PresentAction::PageChanged(page) => {
                self.current_page.set(page);
                goto_page(page);
                true
            }
            PresentAction::BlankChanged(b) => {
                self.blank.set(b);
                true
            }
            PresentAction::ExitPresent => {
                exit_present();
                true
            }
            PresentAction::NoChange => false,
        }
    }

    /// Selects Laser, Spotlight, Magnifier, or Normal pointer overlay tool (G.2–G.4).
    pub(crate) fn select_pointer_tool(self, tool: ActivePointerTool) {
        let current = untracked(|| self.pointer_tool.get());
        let next = if current == tool {
            ActivePointerTool::None
        } else {
            tool
        };
        if next != ActivePointerTool::None {
            self.ensure_active();
            self.ink_persistence.set(InkPersistence::Temporary);
        }
        self.pointer_tool.set(next);
    }

    /// Toggles the Laser Pointer overlay tool (G.2).
    #[allow(dead_code)]
    pub(crate) fn toggle_laser(self) {
        self.select_pointer_tool(ActivePointerTool::Laser);
    }

    /// Toggles the Spotlight overlay tool (G.3).
    #[allow(dead_code)]
    pub(crate) fn toggle_spotlight(self) {
        self.select_pointer_tool(ActivePointerTool::Spotlight);
    }

    /// Toggles the Magnifier Lens overlay tool (G.4).
    #[allow(dead_code)]
    pub(crate) fn toggle_magnifier(self) {
        self.select_pointer_tool(ActivePointerTool::Magnifier);
    }

    /// Toggles Black or White blank screen (G.1).
    pub(crate) fn toggle_blank(self, screen: ScreenBlank) {
        let cur = untracked(|| self.blank.get());
        let next = if cur == screen {
            ScreenBlank::None
        } else {
            screen
        };
        if next != ScreenBlank::None {
            self.ensure_active();
        }
        self.blank.set(next);
    }

    /// Toggles solid black blank screen (G.1).
    #[allow(dead_code)]
    pub(crate) fn toggle_blank_black(self) {
        self.toggle_blank(ScreenBlank::Black);
    }

    /// Toggles solid white blank screen (G.1).
    #[allow(dead_code)]
    pub(crate) fn toggle_blank_white(self) {
        self.toggle_blank(ScreenBlank::White);
    }

    /// Switches between Temporary and Fading slide ink persistence (G.5).
    pub(crate) fn toggle_ink_persistence(self) {
        let next = match untracked(|| self.ink_persistence.get()) {
            InkPersistence::Temporary => {
                self.ensure_active();
                self.pointer_tool.set(ActivePointerTool::None);
                InkPersistence::Fading { lifetime_ms: 3_500 }
            }
            InkPersistence::Fading { .. } => InkPersistence::Temporary,
        };
        self.ink_persistence.set(next);
    }

    /// Toggles Fading Slide Ink mode (G.5).
    #[allow(dead_code)]
    pub(crate) fn toggle_fading_ink(self) {
        self.toggle_ink_persistence();
    }

    /// Opens a temporary Whiteboard page or returns to slides (G.6).
    pub(crate) fn toggle_whiteboard(self, bg: WhiteboardBackground) {
        let showing = untracked(|| self.showing_whiteboard.get());
        if showing {
            self.whiteboard.with(WhiteboardDeck::return_to_slides);
            self.showing_whiteboard.set(false);
        } else {
            self.ensure_active();
            let page = self.annotate.active_page();
            self.whiteboard
                .with(|deck| deck.insert_and_activate(page, bg));
            self.whiteboard_style.set(whiteboard_style_id(bg));
            self.showing_whiteboard.set(true);
        }
    }

    /// Switches the active whiteboard canvas background style (`"white" | "grid" | "ruled" | "dotted" | "blackboard"`).
    pub(crate) fn set_whiteboard_style(self, style: &'static str) {
        self.whiteboard_style.set(style);
        let bg = match style {
            "grid" => WhiteboardBackground::Grid,
            "ruled" => WhiteboardBackground::Lined,
            "dotted" => WhiteboardBackground::Dot,
            _ => WhiteboardBackground::Blank,
        };
        self.whiteboard.with(|deck| {
            if let Some(page) = deck.active_page_mut() {
                page.background = bg;
            }
        });
    }

    /// Exports temporary whiteboard pages as a standalone `.expdf` notebook (G.6).
    pub(crate) fn export_whiteboard(self) {
        let nb = match self.whiteboard.with(|d| d.export_to_notebook("Whiteboard")) {
            Ok(Some(nb)) => nb,
            Ok(None) => {
                show_message(t!("command.whiteboard"), t!("notebooks.empty"));
                return;
            }
            Err(err) => {
                show_message(t!("command.whiteboard"), err.to_string());
                return;
            }
        };
        let dialog = SaveDialog::new()
            .file_name("Presentation Whiteboard.expdf".to_owned())
            .filter(FileFilter::new(t!("open.filter.expdf"), ["expdf"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            if let Err(err) = nb.save_atomic(&path) {
                show_message(t!("command.whiteboard"), err.to_string());
            }
        });
    }

    /// Toggles the Curtain Reveal overlay (G.7).
    pub(crate) fn toggle_curtain(self) {
        let on = !untracked(|| self.curtain_active.get());
        if on {
            self.ensure_active();
            self.curtain.with(|c| c.enable());
            self.curtain_fraction
                .set(self.curtain.with(|c| c.revealed_fraction()));
        } else {
            self.curtain.with(|c| c.disable());
        }
        self.curtain_active.set(on);
    }

    /// Changes the curtain reveal direction (G.7).
    pub(crate) fn set_curtain_direction(self, dir: CurtainDirection) {
        self.curtain_dir.set(dir);
        self.curtain.with(|c| c.direction = dir);
    }

    /// Opens the secondary Presenter View window via NSH `open_window` (G.8).
    pub(crate) fn open_presenter_view(self) {
        if untracked(|| self.presenter_open.get()) {
            return;
        }
        self.timer.with(|t| t.start(now_ms()));
        self.timer_paused.set(false);
        let opened = open_window(
            nsh_core::element::desktop::window()
                .id("presenter-view".to_owned())
                .title(move || t!("present.presenter_view.title"))
                .default_size(size(px(820.0), px(580.0)))
                .on_open_change(move |chg: &OpenChange| {
                    if !chg.open {
                        self.presenter_open.set(false);
                    }
                })
                .content(move || presenter_window_content(self)),
        );
        if opened.is_some() {
            self.presenter_open.set(true);
        }
    }

    /// Whether any blocking Present dialog (`keep_prompt_open`) is showing.
    pub(crate) fn is_keep_prompt_open(self) -> bool {
        self.keep_prompt_open.get()
    }

    /// Whether a blocking Present modal needs keyboard focus away from the canvas.
    /// Blank, whiteboard, and curtain overlays render inside the native canvas itself so they
    /// never hide the canvas or block slide keyboard navigation.
    pub(crate) fn is_overlay_active(self) -> bool {
        self.keep_prompt_open.get()
    }

    /// Active pointer overlay tool for UI pressed states.
    pub(crate) fn pointer_tool(self) -> ActivePointerTool {
        self.pointer_tool.get()
    }

    /// Value for the page canvas `"presentTool"` prop: `"laser" | "spotlight" | "magnifier" | "fadingInk"`.
    pub(crate) fn canvas_tool_prop(self) -> Option<&'static str> {
        if !self.active.get() {
            return None;
        }
        match self.pointer_tool.get() {
            ActivePointerTool::Laser => Some("laser"),
            ActivePointerTool::Spotlight => Some("spotlight"),
            ActivePointerTool::Magnifier => Some("magnifier"),
            ActivePointerTool::None => match self.ink_persistence.get() {
                InkPersistence::Fading { .. } => Some("fadingInk"),
                InkPersistence::Temporary => None,
            },
        }
    }

    /// Value for the page canvas `"presentBlank"` prop: `"black" | "white"`.
    pub(crate) fn canvas_blank_prop(self) -> Option<&'static str> {
        if !self.active.get() {
            return None;
        }
        match self.blank.get() {
            ScreenBlank::Black => Some("black"),
            ScreenBlank::White => Some("white"),
            ScreenBlank::None => None,
        }
    }

    /// Value for the page canvas `"presentCurtain"` prop: `"top:<f>" | "bottom:<f>" | "left:<f>" | "right:<f>"`.
    pub(crate) fn canvas_curtain_prop(self) -> Option<String> {
        if !self.active.get() || !self.curtain_active.get() {
            return None;
        }
        let dir = match self.curtain_dir.get() {
            CurtainDirection::TopToBottom => "top",
            CurtainDirection::BottomToTop => "bottom",
            CurtainDirection::LeftToRight => "left",
            CurtainDirection::RightToLeft => "right",
        };
        let frac = self.curtain_fraction.get().clamp(0.0, 1.0);
        Some(format!("{dir}:{frac:.3}"))
    }

    /// Value for the page canvas `"presentWhiteboard"` prop: `"white" | "grid" | "ruled" | "dotted" | "blackboard"`.
    pub(crate) fn canvas_whiteboard_prop(self) -> Option<&'static str> {
        if !self.active.get() || !self.showing_whiteboard.get() {
            return None;
        }
        Some(self.whiteboard_style.get())
    }

    /// Whether a Present toolbar command should appear toggled on (G.1–G.7).
    pub(crate) fn is_on(self, id: CommandId) -> bool {
        match id {
            CommandId::PresentLaser => self.pointer_tool.get() == ActivePointerTool::Laser,
            CommandId::PresentSpotlight => self.pointer_tool.get() == ActivePointerTool::Spotlight,
            CommandId::PresentMagnifier => self.pointer_tool.get() == ActivePointerTool::Magnifier,
            CommandId::PresentBlankBlack => self.blank.get() == ScreenBlank::Black,
            CommandId::PresentBlankWhite => self.blank.get() == ScreenBlank::White,
            CommandId::PresentFadingInk => {
                matches!(self.ink_persistence.get(), InkPersistence::Fading { .. })
            }
            CommandId::PresentWhiteboard => self.showing_whiteboard.get(),
            CommandId::PresentCurtain => self.curtain_active.get(),
            _ => false,
        }
    }

    /// Updates live pointer coordinates over the slide stage for same-frame Laser/Spotlight/Magnifier rendering (G.2–G.4).
    pub(crate) fn update_pointer(self, x: f32, y: f32) {
        self.pointer_pos.set(Some((x, y)));
        match untracked(|| self.pointer_tool.get()) {
            ActivePointerTool::Laser => {
                self.laser
                    .with(|l| l.move_pointer(PagePoint { x, y }, now_ms()));
            }
            ActivePointerTool::Spotlight => {
                self.spotlight.with(|s| s.move_to(PagePoint { x, y }));
            }
            ActivePointerTool::Magnifier => {
                self.magnifier.with(|m| m.move_to(PagePoint { x, y }));
            }
            ActivePointerTool::None => {}
        }
    }
}

fn whiteboard_style_id(bg: WhiteboardBackground) -> &'static str {
    match bg {
        WhiteboardBackground::Blank => "white",
        WhiteboardBackground::Grid => "grid",
        WhiteboardBackground::Lined => "ruled",
        WhiteboardBackground::Dot => "dotted",
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Compact pill button used inside the floating Present HUD.
fn hud_chip(
    label: impl Into<SharedString>,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = label.into();
    button()
        .accessibility_label(label.clone())
        .on_press(on_press)
        .h(px(26.0))
        .px_2p5()
        .rounded_full()
        .items_center()
        .justify_center()
        .bg(move || {
            if active {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .hover(|s| s.opacity(0.88))
        .active(|s| s.opacity(0.7))
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if active {
                        theme().primary_foreground
                    } else {
                        theme().secondary_foreground
                    }
                }),
        )
}

/// Floating pill container inside [`present_overlays`].
fn hud_pill() -> View {
    view()
        .pointer_events(PointerEvents::Auto)
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded_full()
        .bg(move || theme().popover)
        .border_1()
        .border_color(move || theme().border)
        .shadow_lg()
}

/// Compact floating HUD overlays rendered over the page canvas in Present mode (G.1–G.7).
/// Mounted inside the canvas's relative container with `PointerEvents::BoxNone` so clicks pass
/// straight through to the PDF canvas everywhere except on the floating HUD buttons.
pub(crate) fn present_overlays(state: PresentState, canvas: ElementRef) -> impl IntoElement {
    let laser_options_open = signal(false);
    effect(move || {
        if state.pointer_tool() != ActivePointerTool::Laser
            && untracked(|| laser_options_open.get())
        {
            laser_options_open.set(false);
            state.annotate.set_pen_popover_open(false);
        }
    });
    cleanup(move || {
        if untracked(|| laser_options_open.get()) {
            state.annotate.set_pen_popover_open(false);
        }
    });

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .justify_end()
        .items_center()
        .pb_4()
        .child(dynamic(move || {
            if !state.active.get() {
                return view().pointer_events(PointerEvents::None);
            }
            let blank = state.blank.get();
            let wb = state.showing_whiteboard.get();
            let curtain = state.curtain_active.get();
            let tool = state.pointer_tool();
            let fading = matches!(state.ink_persistence.get(), InkPersistence::Fading { .. });
            if blank == ScreenBlank::None
                && !wb
                && !curtain
                && tool == ActivePointerTool::None
                && !fading
            {
                return view().pointer_events(PointerEvents::None);
            }

            let mut stack = view()
                .pointer_events(PointerEvents::BoxNone)
                .items_center()
                .gap_2();

            // Blank screen quick-resume pill (G.1)
            if blank != ScreenBlank::None {
                let title = match blank {
                    ScreenBlank::Black => format!(
                        "{} | Click or press Esc to resume",
                        t!("command.present.blank_black")
                    ),
                    ScreenBlank::White => format!(
                        "{} | Click or press Esc to resume",
                        t!("command.present.blank_white")
                    ),
                    ScreenBlank::None => String::new(),
                };
                stack = stack.child(
                    hud_pill()
                        .child(
                            text(title)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().popover_foreground),
                        )
                        .child(hud_chip(t!("present.resume_slides"), true, move || {
                            state.toggle_blank(ScreenBlank::None);
                        })),
                );
            }

            // Whiteboard floating controls pill (G.6)
            if wb {
                let current_style = state.whiteboard_style.get();
                let mut pill = hud_pill().child(
                    text(t!("command.whiteboard"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                );
                for (id, label) in [
                    ("white", "White"),
                    ("grid", "Grid"),
                    ("ruled", "Ruled"),
                    ("dotted", "Dotted"),
                    ("blackboard", "Blackboard"),
                ] {
                    pill = pill.child(hud_chip(label, current_style == id, move || {
                        state.set_whiteboard_style(id);
                    }));
                }
                pill = pill
                    .child(hud_chip("Clear", false, move || {
                        canvas.command("clearWhiteboard", JsonValue::Null);
                    }))
                    .child(hud_chip(
                        t!("present.whiteboard.export"),
                        false,
                        move || {
                            state.export_whiteboard();
                        },
                    ))
                    .child(hud_chip(t!("present.resume_slides"), false, move || {
                        state.toggle_whiteboard(WhiteboardBackground::Blank);
                    }));
                stack = stack.child(pill);
            }

            // Curtain reveal controls pill (G.7)
            if curtain {
                let pct = (state.curtain_fraction.get() * 100.0).round() as u32;
                let dir = state.curtain_dir.get();
                let mut pill = hud_pill().child(
                    text(t!("present.curtain.revealed", percent = pct))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .tabular_nums()
                        .text_color(move || theme().popover_foreground),
                );
                for (d, label) in [
                    (CurtainDirection::TopToBottom, "Top"),
                    (CurtainDirection::BottomToTop, "Bottom"),
                    (CurtainDirection::LeftToRight, "Left"),
                    (CurtainDirection::RightToLeft, "Right"),
                ] {
                    pill = pill.child(hud_chip(label, dir == d, move || {
                        state.set_curtain_direction(d);
                    }));
                }
                pill = pill
                    .child(hud_chip(
                        t!("present.curtain.step_more"),
                        false,
                        move || {
                            let f = state.curtain.with(|c| {
                                c.step_reveal();
                                c.revealed_fraction()
                            });
                            state.curtain_fraction.set(f);
                        },
                    ))
                    .child(hud_chip(
                        t!("present.curtain.step_less"),
                        false,
                        move || {
                            let f = state.curtain.with(|c| {
                                c.step_hide();
                                c.revealed_fraction()
                            });
                            state.curtain_fraction.set(f);
                        },
                    ))
                    .child(hud_chip("×", false, move || {
                        state.toggle_curtain();
                    }));
                stack = stack.child(pill);
            }

            // Active pointer / fading slide ink pill (G.2–G.5)
            if tool == ActivePointerTool::Laser {
                let live = state.annotate.live_settings();
                let hud_sep = || view().w(px(1.0)).h(px(16.0)).bg(move || theme().border);

                let mut pill = hud_pill()
                    .child(
                        view()
                            .w(px(10.0))
                            .h(px(10.0))
                            .rounded_full()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || {
                                AdaptiveColor::from(Hsla::from(rgb(laser_ui::laser_color(live))))
                            }),
                    )
                    .child(
                        text(move || t!("command.present.laser"))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                    );

                for mode in LaserMode::ALL {
                    let short_key = laser_ui::laser_mode_short_key(mode);
                    let full_key = laser_ui::laser_mode_label_key(mode);
                    let active_mode = move || laser_ui::laser_mode(live) == mode;
                    pill = pill.child(
                        button()
                            .selected(active_mode)
                            .accessibility_label(move || Some(SharedString::from(t!(full_key))))
                            .on_press(move || laser_ui::set_laser_mode(live, mode))
                            .cursor(Cursor::Pointer)
                            .h(px(26.0))
                            .px_2p5()
                            .rounded_full()
                            .items_center()
                            .justify_center()
                            .bg(move || {
                                if active_mode() {
                                    theme().primary
                                } else {
                                    theme().secondary
                                }
                            })
                            .hover(|s| s.opacity(0.88))
                            .active(|s| s.opacity(0.7))
                            .child(
                                text(move || t!(short_key))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        if active_mode() {
                                            theme().primary_foreground
                                        } else {
                                            theme().secondary_foreground
                                        }
                                    }),
                            ),
                    );
                }

                let options_trigger = button()
                    .selected(move || laser_options_open.get())
                    .accessibility_label(t!("laser.popover_title"))
                    .cursor(Cursor::Pointer)
                    .h(px(26.0))
                    .px_2p5()
                    .rounded_full()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .bg(move || {
                        if laser_options_open.get() {
                            theme().accent
                        } else {
                            theme().secondary
                        }
                    })
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.75))
                    .child(
                        text(move || {
                            let w_str =
                                laser_ui::format_laser_number(laser_ui::laser_width_px(live));
                            let s_str =
                                laser_ui::format_laser_number(laser_ui::laser_disappear_secs(live));
                            format!(
                                "{w_str} {} | {s_str} {}",
                                t!("settings.unit.px"),
                                t!("settings.unit.seconds")
                            )
                        })
                        .text_size(px(11.5))
                        .tabular_nums()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().secondary_foreground),
                    )
                    .child(dropdown_arrow());

                let turn_off: Rc<dyn Fn()> = Rc::new(move || {
                    laser_options_open.set(false);
                    state.annotate.set_pen_popover_open(false);
                    state.select_pointer_tool(ActivePointerTool::None);
                });

                let options_popover = popover()
                    .open(move || Some(laser_options_open.get()))
                    .on_open_change(move |ev: &PopoverEvent| {
                        if let &PopoverEvent::OpenChange(next, _) = ev {
                            laser_options_open.set(next);
                            state.annotate.set_pen_popover_open(next);
                        }
                    })
                    .placement(Placement::Top)
                    .align(Align::Center)
                    .offset(px(8.0))
                    .margin(px(8.0))
                    .trigger(options_trigger)
                    .child(laser_ui::laser_popover_card(live, Some(turn_off)));

                pill = pill
                    .child(hud_sep())
                    .child(laser_ui::laser_preset_swatch_row(live, 18.0, 5.0))
                    .child(hud_sep())
                    .child(options_popover)
                    .child(hud_chip("×", false, move || {
                        laser_options_open.set(false);
                        state.annotate.set_pen_popover_open(false);
                        state.select_pointer_tool(ActivePointerTool::None);
                    }));
                stack = stack.child(pill);
            } else if tool != ActivePointerTool::None || fading {
                let label = match tool {
                    ActivePointerTool::Laser => t!("command.present.laser"),
                    ActivePointerTool::Spotlight => t!("command.present.spotlight"),
                    ActivePointerTool::Magnifier => t!("command.present.magnifier"),
                    ActivePointerTool::None => t!("command.present.fading_ink"),
                };
                let mut pill = hud_pill().child(
                    text(label)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                );
                if fading {
                    pill = pill.child(hud_chip("Clear ink", false, move || {
                        canvas.command("clearSlideInk", JsonValue::Null);
                    }));
                }
                pill = pill.child(hud_chip("×", false, move || {
                    if tool != ActivePointerTool::None {
                        state.select_pointer_tool(ActivePointerTool::None);
                    }
                    if fading {
                        state.ink_persistence.set(InkPersistence::Temporary);
                    }
                }));
                stack = stack.child(pill);
            }

            stack
        }))
}

/// Dialog prompting whether to Keep or Discard temporary presentation ink (G.5).
pub(crate) fn keep_ink_dialog(state: PresentState) -> impl IntoElement {
    let close = move || state.discard_slide_ink();
    let body = view()
        .w(px(380.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("present.ink.keep_title"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            text(move || t!("present.ink.keep_hint"))
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button(
                    "present.ink.discard",
                    Tone::Plain,
                    move || {
                        state.discard_slide_ink();
                    },
                ))
                .child(crate::shell::primary_button(
                    "present.ink.keep",
                    move || {
                        state.keep_slide_ink();
                    },
                )),
        );
    list_dialog(t!("present.ink.keep_title"), close, card(body))
}

/// Renders one slide page of `path` to a PNG data URI for the Presenter View preview cards.
fn render_slide_preview_uri(
    path: &std::path::Path,
    page: usize,
    target_width: f32,
) -> Option<String> {
    let resolved = crate::expdf::resolve_open_path(path);
    let doc = ecclesia_mupdf::Document::open(&resolved).ok()?;
    let loaded = doc.load_page(page).ok()?;
    let bounds = loaded.bounds().ok()?;
    let w = (bounds.x1 - bounds.x0).max(1.0);
    let scale = (target_width / w).clamp(0.15, 2.0);
    let png = loaded
        .render(&Matrix::scale(scale, scale), Background::White)
        .ok()?
        .to_png()
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

/// Secondary Presenter View window body: live current & next slide previews, speaker notes & live 1s elapsed timer (G.8).
fn presenter_window_content(state: PresentState) -> impl IntoElement {
    let tick = signal(0u64);
    let alive = Rc::new(Cell::new(true));
    let alive_timer = Rc::clone(&alive);
    let alive_render = Rc::clone(&alive);
    cleanup(move || alive.set(false));

    // Live 1-second timer tick so the elapsed clock updates continuously while Presenter View is open.
    spawn(async move {
        loop {
            let _ = blocking(|| std::thread::sleep(Duration::from_secs(1))).await;
            if !alive_timer.get() {
                break;
            }
            tick.update(|n| *n = n.wrapping_add(1));
        }
    });

    let current_preview = signal(None::<String>);
    let next_preview = signal(None::<String>);
    let render_gen = stored(0u64);

    // Re-render current and next slide previews asynchronously whenever the slide or document changes.
    effect(move || {
        let path = state.doc_path.get();
        let cur = state.current_page.get();
        let count = state.page_count.get();
        let generation = render_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        let Some(path) = path else {
            current_preview.set(None);
            next_preview.set(None);
            return;
        };
        let has_next = cur + 1 < count;
        let alive_check = Rc::clone(&alive_render);
        spawn(async move {
            let rendered = blocking(move || {
                let cur_uri = render_slide_preview_uri(&path, cur, 420.0);
                let next_uri = if has_next {
                    render_slide_preview_uri(&path, cur + 1, 280.0)
                } else {
                    None
                };
                (cur_uri, next_uri)
            })
            .await;
            if !alive_check.get() {
                return;
            }
            if render_gen.with(|g| *g) == generation
                && let Ok((cur_uri, next_uri)) = rendered
            {
                current_preview.set(cur_uri);
                next_preview.set(next_uri);
            }
        });
    });

    let note_draft = signal(String::new());
    let slide_index = move || state.current_page.get();
    let total_slides = move || state.page_count.get().max(1);

    view()
        .flex_1()
        .p_4()
        .gap_3()
        .bg(move || theme().background)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .child(
                    text(move || {
                        format!(
                            "{} / {}",
                            t!("present.presenter_view.slide", page = slide_index() + 1),
                            total_slides()
                        )
                    })
                    .flex_1()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().foreground),
                )
                .child(
                    text(move || {
                        let _ = tick.get();
                        state.timer.with(|t| t.format_elapsed(now_ms()))
                    })
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tabular_nums()
                    .text_color(move || theme().primary),
                )
                .child(dynamic(move || {
                    let paused = state.timer_paused.get();
                    hud_chip(if paused { "Resume" } else { "Pause" }, paused, move || {
                        if paused {
                            state.timer.with(|t| t.start(now_ms()));
                            state.timer_paused.set(false);
                        } else {
                            state.timer.with(|t| t.pause(now_ms()));
                            state.timer_paused.set(true);
                        }
                        tick.update(|n| *n = n.wrapping_add(1));
                    })
                    .into_element()
                }))
                .child(hud_chip(
                    t!("present.presenter_view.reset_timer"),
                    false,
                    move || {
                        state.timer.with(|t| t.reset());
                        state.timer.with(|t| t.start(now_ms()));
                        state.timer_paused.set(false);
                        tick.update(|n| *n = n.wrapping_add(1));
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .gap_3()
                .h(px(220.0))
                .child(slide_preview_card(
                    move || {
                        format!(
                            "Current | Slide {} of {}",
                            slide_index() + 1,
                            total_slides()
                        )
                    },
                    current_preview,
                    move || format!("Slide {}", slide_index() + 1),
                    true,
                ))
                .child(slide_preview_card(
                    move || {
                        let next = slide_index() + 1;
                        let total = total_slides();
                        if next < total {
                            format!("Next | Slide {} of {}", next + 1, total)
                        } else {
                            "Next | End of presentation".to_owned()
                        }
                    },
                    next_preview,
                    move || {
                        let next = slide_index() + 1;
                        if next < total_slides() {
                            format!("Slide {}", next + 1)
                        } else {
                            "End of presentation".to_owned()
                        }
                    },
                    false,
                )),
        )
        .child(
            nsh_base::input()
                .value(move || {
                    let p = slide_index();
                    state
                        .notes
                        .with(|n| n.note_for(p).map(str::to_owned))
                        .unwrap_or_else(|| note_draft.get())
                })
                .multiline(true)
                .flex_1()
                .min_h(px(160.0))
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().input)
                .focus(|s| s.border_color(move || theme().ring))
                .bg(move || theme().card)
                .text_size(px(14.0))
                .text_color(move || theme().card_foreground)
                .placeholder_color(move || color(theme().muted_foreground))
                .caret_color(move || color(theme().card_foreground))
                .on_change(move |txt: &str| {
                    let p = untracked(slide_index);
                    note_draft.set(txt.to_owned());
                    state.notes.with(|n| n.set_note(p, txt));
                })
                .placeholder(t!("present.presenter_view.notes_placeholder"))
                .label(t!("present.presenter_view.notes")),
        )
}

/// Preview card displaying either the current or next slide in the Presenter View window.
fn slide_preview_card(
    heading: impl Fn() -> String + Copy + 'static,
    preview_uri: Signal<Option<String>>,
    fallback: impl Fn() -> String + Copy + 'static,
    primary_card: bool,
) -> View {
    let mut card_view = view()
        .p_2()
        .gap_1p5()
        .rounded(px(8.0))
        .bg(move || theme().card)
        .border_1()
        .border_color(move || {
            if primary_card {
                theme().primary
            } else {
                theme().border
            }
        });
    if primary_card {
        card_view = card_view.flex_1();
    } else {
        card_view = card_view.w(px(270.0)).flex_shrink_0();
    }
    card_view
        .child(
            text(heading)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .rounded(px(6.0))
                .overflow_hidden()
                .bg(move || theme().muted)
                .items_center()
                .justify_center()
                .child(dynamic(move || match preview_uri.get() {
                    Some(uri) => image(uri)
                        .w_full()
                        .h_full()
                        .object_fit(ResizeMode::Contain)
                        .into_element(),
                    None => text(fallback)
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground)
                        .into_element(),
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_ink::stroke::Stroke;

    #[test]
    fn clicker_keys_advance_and_blank_slides() {
        let mut session = PresentSession::start(5, 1);
        assert_eq!(
            session.handle_key(ClickerKey::Next),
            PresentAction::PageChanged(2)
        );
        assert_eq!(
            session.handle_key(ClickerKey::ToggleBlack),
            PresentAction::BlankChanged(ScreenBlank::Black)
        );
        assert_eq!(
            session.handle_key(ClickerKey::ToggleWhite),
            PresentAction::BlankChanged(ScreenBlank::White)
        );
    }

    #[test]
    fn slide_ink_keeps_strokes_as_annotations() {
        let mut layer = SlideInkLayer::new();
        let mut stroke = Stroke::new();
        stroke.push(ecclesia_ink::stroke::InkPoint {
            x: 100.0,
            y: 100.0,
            width: 3.0,
        });
        stroke.push(ecclesia_ink::stroke::InkPoint {
            x: 200.0,
            y: 140.0,
            width: 3.0,
        });
        layer.add_stroke(ecclesia_features::present::SlideStroke {
            page: 0,
            stroke,
            color: [1.0, 0.0, 0.0],
            base_opacity: 1.0,
            persistence: InkPersistence::Temporary,
            finished_at_ms: 0,
        });
        assert!(layer.total_strokes() > 0);
        let changes = layer.keep_to_changes("Presenter", 1_000);
        assert_eq!(changes.len(), 1);
    }
}
