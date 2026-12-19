//! Native 10-chapter, 37-step Interactive Spotlight Walkthrough for EcclesiaPDF.
//!
//! Mirrors the interactive HTML walkthrough prototype natively inside EcclesiaPDF:
//! - Sticky top control bar with practice-mode notice, 10-chapter selector, "Restart chapter",
//!   and "From the beginning" controls.
//! - Live 4-strip dimmed scrim framing the real UI region being explained with a glowing
//!   spotlight ring.
//! - Anchored callout card with chapter eyebrow, concise instructions, shortcut chip, optional
//!   live "Try it now" command trigger, Chapters jumper popover, Previous / Next / Finish,
//!   keyboard navigation (`Left` / `Right` / `Esc`), and an end-of-tour toast.

use ecclesia_features::modes::Mode;
use nsh_base::{button, theme};
use nsh_core::element::AdaptiveColor;
use nsh_core::keymap::When;
use nsh_core::prelude::*;

use crate::commands::CommandId;
use crate::onboarding::Onboarding;

/// Target UI region illuminated through the live spotlight cutout over the EcclesiaPDF window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpotlightRegion {
    Titlebar,
    Workspaces,
    ModeSwitcher,
    AllTools,
    ContextToolbar,
    LeftRail,
    LeftSidebar,
    CenterTop,
    CenterCanvas,
    RightInspector,
    SettingsButton,
}

impl SpotlightRegion {
    /// Fractional `(x, y, width, height)` cutout box inside the main app area (below the sticky
    /// walkthrough bar) so the spotlight scales cleanly across window sizes.
    #[must_use]
    pub(crate) const fn cutout_pct(self) -> (f32, f32, f32, f32) {
        match self {
            Self::Titlebar => (0.01, 0.01, 0.98, 0.08),
            Self::Workspaces => (0.06, 0.01, 0.24, 0.08),
            Self::ModeSwitcher => (0.04, 0.09, 0.42, 0.08),
            Self::AllTools => (0.45, 0.09, 0.14, 0.08),
            Self::ContextToolbar => (0.58, 0.09, 0.40, 0.08),
            Self::LeftRail => (0.005, 0.17, 0.05, 0.78),
            Self::LeftSidebar => (0.05, 0.17, 0.20, 0.78),
            Self::CenterTop => (0.24, 0.17, 0.56, 0.16),
            Self::CenterCanvas => (0.20, 0.22, 0.60, 0.64),
            Self::RightInspector => (0.76, 0.17, 0.23, 0.78),
            Self::SettingsButton => (0.86, 0.01, 0.13, 0.08),
        }
    }

    /// Preferred placement of the anchored callout card relative to this spotlight region.
    #[must_use]
    pub(crate) const fn card_position(self) -> CardPosition {
        match self {
            Self::Titlebar
            | Self::Workspaces
            | Self::ModeSwitcher
            | Self::AllTools
            | Self::ContextToolbar
            | Self::CenterTop
            | Self::SettingsButton => CardPosition::BelowCenter,
            Self::LeftRail | Self::LeftSidebar => CardPosition::RightOfLeft,
            Self::RightInspector => CardPosition::LeftOfRight,
            Self::CenterCanvas => CardPosition::BottomCenter,
        }
    }
}

/// Anchoring zone for the floating callout card so it stays clear of the spotlight cutout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardPosition {
    BelowCenter,
    RightOfLeft,
    LeftOfRight,
    BottomCenter,
}

/// One walkthrough chapter metadata entry.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WalkthroughChapter {
    pub(crate) number: usize,
    pub(crate) title: &'static str,
    pub(crate) summary: &'static str,
}

/// One step inside the 10-chapter interactive walkthrough.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WalkthroughStep {
    pub(crate) chapter_idx: usize,
    pub(crate) title: &'static str,
    pub(crate) body: &'static str,
    pub(crate) shortcut: Option<&'static str>,
    pub(crate) region: SpotlightRegion,
    pub(crate) try_action: Option<(&'static str, CommandId)>,
}

/// All 10 walkthrough chapters covering every major EcclesiaPDF workflow.
pub(crate) const WALKTHROUGH_CHAPTERS: [WalkthroughChapter; 10] = [
    WalkthroughChapter {
        number: 1,
        title: "How EcclesiaPDF works",
        summary: "Tabs, named workspaces, 6 specialized modes, and All Tools.",
    },
    WalkthroughChapter {
        number: 2,
        title: "Home Library & opening files",
        summary: "Recent documents, search, favorites, and multi-format tabs.",
    },
    WalkthroughChapter {
        number: 3,
        title: "Reading, navigation & paper themes",
        summary: "Sidebars, outlines, Light/Sepia/Dark paper, and Reading Ruler.",
    },
    WalkthroughChapter {
        number: 4,
        title: "Selecting text & floating popup",
        summary: "One-click pastel swatches, callouts, copy, and the Dictionary icon.",
    },
    WalkthroughChapter {
        number: 5,
        title: "Offline Dictionary & Study Studio",
        summary: "Shift+D auto-lookup, 4 styles, semantic colors, 1-5 Mastery Sync & Word Wise.",
    },
    WalkthroughChapter {
        number: 6,
        title: "Annotations, ink & callout cards",
        summary: "Stylus pens, pinned callout notes, and the document-scoped Inspector.",
    },
    WalkthroughChapter {
        number: 7,
        title: "All Tools & Pro PDF Studio",
        summary: "34 professional PDF tools plus DjVu, EPUB, and MOBI converters.",
    },
    WalkthroughChapter {
        number: 8,
        title: "Markdown & Notebook writing",
        summary: "Read/Split/Edit Markdown studio with math and 1 GB low-RAM streaming.",
    },
    WalkthroughChapter {
        number: 9,
        title: "Present Mode & Read Aloud",
        summary: "Laser pointer, spotlight beam, whiteboard, and voice Read Aloud.",
    },
    WalkthroughChapter {
        number: 10,
        title: "Settings & customization",
        summary: "Live dictionary toggles, offline .edp packs, icon packs, and shortcuts.",
    },
];

/// All 37 walkthrough steps ordered sequentially across the 10 chapters.
pub(crate) const WALKTHROUGH_STEPS: [WalkthroughStep; 37] = [
    // Chapter 1: How EcclesiaPDF works (4 steps)
    WalkthroughStep {
        chapter_idx: 0,
        title: "Welcome to EcclesiaPDF",
        body: "This interactive tour guides you across every major workspace in EcclesiaPDF. Use Next, Previous, or the Left/Right arrow keys. Press Esc anytime to close.",
        shortcut: Some("Help menu"),
        region: SpotlightRegion::Titlebar,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 0,
        title: "Workspaces & Tab Groups",
        body: "Switch between named Workspaces (Research, Teaching, Personal) to save and restore entire sets of open tabs in one click.",
        shortcut: Some("Ctrl+Shift+A"),
        region: SpotlightRegion::Workspaces,
        try_action: Some(("Open Tab List", CommandId::TabList)),
    },
    WalkthroughStep {
        chapter_idx: 0,
        title: "Six Focused Modes",
        body: "EcclesiaPDF adapts its toolbar to your current task: Read, Annotate, Write, Study, Present, and Markdown. Each mode remembers its own tool layout.",
        shortcut: None,
        region: SpotlightRegion::ModeSwitcher,
        try_action: Some(("Customize Toolbar", CommandId::CustomizeToolbar)),
    },
    WalkthroughStep {
        chapter_idx: 0,
        title: "All Tools (30 Pro PDF Operations)",
        body: "Click All Tools anytime to access 30 built-in offline PDF tools: Combine, Organize, OCR, Convert, Sign, Redact, Compare, and Optimize.",
        shortcut: Some("Ctrl+K"),
        region: SpotlightRegion::AllTools,
        try_action: Some(("Open Command Palette", CommandId::OpenPalette)),
    },
    // Chapter 2: Home Library & opening files (3 steps)
    WalkthroughStep {
        chapter_idx: 1,
        title: "The Home Digital Library",
        body: "Open PDFs, EPUBs, MOBI books, DjVu scans, or massive Markdown documents from the Home Library or by dropping files directly onto the window.",
        shortcut: Some("Ctrl+O"),
        region: SpotlightRegion::CenterTop,
        try_action: Some(("Open File...", CommandId::OpenFile)),
    },
    WalkthroughStep {
        chapter_idx: 1,
        title: "Instant Library Search & Multi-Format Tabs",
        body: "Search recent documents by name or filter by format. Every supported format opens natively in fast, low-memory tabs.",
        shortcut: Some("Ctrl+O"),
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 1,
        title: "Resume Right Where You Left Off",
        body: "Each document remembers your exact page, zoom level, highlights, and bookmarks so you return immediately to deep work.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    // Chapter 3: Reading, navigation & paper themes (4 steps)
    WalkthroughStep {
        chapter_idx: 2,
        title: "Left Navigation Rail",
        body: "Switch between Pages, Outline, Bookmarks, Favorites, and Annotations from the left rail, or press F12 to hide the sidebar for distraction-free reading.",
        shortcut: Some("F12"),
        region: SpotlightRegion::LeftRail,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 2,
        title: "Thumbnails & Document Outline",
        body: "Jump across chapters via the table of contents or page thumbnails. Press G or Ctrl+G to jump directly to any page number.",
        shortcut: Some("Ctrl+G"),
        region: SpotlightRegion::LeftSidebar,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 2,
        title: "Light, Sepia & Dark Paper Themes",
        body: "Recolor PDF pages cleanly into warm Sepia or Dark paper while keeping equations, diagrams, and typography crisp.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: Some(("Choose Theme", CommandId::ChooseTheme)),
    },
    WalkthroughStep {
        chapter_idx: 2,
        title: "Reading Ruler & Reflow Aids",
        body: "Enable the Reading Ruler to keep a translucent focus band over dense academic columns, or switch on Bionic Reading and Reflow.",
        shortcut: None,
        region: SpotlightRegion::ContextToolbar,
        try_action: None,
    },
    // Chapter 4: Selecting text & floating popup (3 steps)
    WalkthroughStep {
        chapter_idx: 3,
        title: "Select Any Word or Passage",
        body: "Double-click a word or drag across a sentence on any PDF page. EcclesiaPDF anchors a compact floating pill directly above your selection.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 3,
        title: "One-Click Swatches & Markup Actions",
        body: "Pick any pastel swatch circle to highlight immediately, or use Highlight, Underline, Callout Comment, and Copy. Right-click the pill to customize its buttons.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 3,
        title: "Instant Dictionary Book Icon",
        body: "Click the Open Book icon right inside the floating selection popup (or press Shift+D) to look up the highlighted word automatically in your offline dictionaries.",
        shortcut: Some("Shift+D"),
        region: SpotlightRegion::CenterCanvas,
        try_action: Some(("Open Dictionary", CommandId::Dictionary)),
    },
    // Chapter 5: Offline Dictionary & Study Studio (7 steps)
    WalkthroughStep {
        chapter_idx: 4,
        title: "Resizable Standalone Dictionary Window",
        body: "Press Shift+D on a selected word to open the movable Offline Dictionary window, resizable from all angles so it sits cleanly beside your PDF.",
        shortcut: Some("Shift+D"),
        region: SpotlightRegion::CenterCanvas,
        try_action: Some(("Open Dictionary", CommandId::Dictionary)),
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "Four Switchable Study Designs",
        body: "Switch live between Ecclesia Hybrid (default), Editorial Marginalia, Lumina Lens, and Lexicon Workbench without losing your current lookup.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "Portable Word Bookmarks",
        body: "Click Bookmark word to save terms into a portable dictionary_bookmarks.json file you can export, back up, and merge across computers.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "1-5 Mastery Sync Scale",
        body: "Track each word from 1 New (sky blue) through 5 Known (clean). Changing mastery updates its highlight color across open PDFs immediately.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "Color-Coded Synonyms, Antonyms & Related",
        body: "Emerald Synonyms, rose Antonyms, and indigo Related pills appear above the definitions. Click any pill to chain-lookup along your breadcrumb trail.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "Clickable Inline Definition Words",
        body: "Tinted words inside definitions and examples are interactive links. Click any highlighted term to jump straight to its definition.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 4,
        title: "Live PDF Mastery Highlights & Word Wise",
        body: "On the live PDF canvas, tracked words show soft 1-5 mastery washes and non-overlapping Word Wise ruby glosses above rare terms (toggleable anytime in Settings).",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: Some(("Open Daily Review", CommandId::DailyReview)),
    },
    // Chapter 6: Annotations, ink & callout cards (3 steps)
    WalkthroughStep {
        chapter_idx: 5,
        title: "Annotate & Ink Toolbar",
        body: "Switch to Annotate or Write mode for highlights, underlines, squigglies, pens, erasers, lasso selection, and geometric shape guides.",
        shortcut: None,
        region: SpotlightRegion::ContextToolbar,
        try_action: Some(("Switch to Annotate Mode", CommandId::Mode(Mode::Annotate))),
    },
    WalkthroughStep {
        chapter_idx: 5,
        title: "Inline Pinned Callout Cards",
        body: "Attach rich styled notes directly to highlights. Pin a callout card beside the paragraph, double-click to edit, or drag it anywhere on the page.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 5,
        title: "Document-Scoped Right Inspector",
        body: "Review annotation properties, comments, and search results in the right Inspector. Switching tabs automatically scopes the panel to the active document.",
        shortcut: None,
        region: SpotlightRegion::RightInspector,
        try_action: None,
    },
    // Chapter 7: All Tools & Pro PDF Studio (4 steps)
    WalkthroughStep {
        chapter_idx: 6,
        title: "30 Built-In Pro PDF Tools",
        body: "Every professional PDF tool runs locally offline: Combine, Organize Pages, Split, Crop, Watermark, Headers, Bates Numbering, Forms, and more.",
        shortcut: None,
        region: SpotlightRegion::AllTools,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 6,
        title: "Built-In DjVu, EPUB & MOBI to PDF",
        body: "Convert DjVu scans (with compact MRC compression and optional OCR) as well as EPUB and MOBI ebooks into fixed-layout or reflowed PDFs.",
        shortcut: None,
        region: SpotlightRegion::AllTools,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 6,
        title: "Scan & OCR with Tesseract",
        body: "Make scanned PDFs searchable with built-in Tesseract OCR support. Auto-detects Tesseract or lets you point directly to a local folder.",
        shortcut: None,
        region: SpotlightRegion::AllTools,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 6,
        title: "Redact, Sign, Optimize & Compare",
        body: "Permanently scrub sensitive text, apply signatures and certificates, compress large PDFs, or visually compare two manuscript revisions.",
        shortcut: None,
        region: SpotlightRegion::AllTools,
        try_action: None,
    },
    // Chapter 8: Markdown & Notebook writing (3 steps)
    WalkthroughStep {
        chapter_idx: 7,
        title: "Read, Split & Edit Markdown Studio",
        body: "Open .md files alongside PDFs in tabs. EcclesiaPDF streams massive 500 MB to 1 GB math-heavy Markdown files smoothly with low memory usage.",
        shortcut: None,
        region: SpotlightRegion::ModeSwitcher,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 7,
        title: "Markdown Editing & Shift+D Lookup",
        body: "Format Markdown with keyboard shortcuts, or highlight any word in your draft and press Shift+D to consult your offline dictionaries.",
        shortcut: Some("Shift+D"),
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 7,
        title: "Synchronized Live Preview & PDF Export",
        body: "Preview headings, equations, and code blocks live beside the editor, and export straight to a clean PDF when ready to share.",
        shortcut: None,
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    // Chapter 9: Present Mode & Read Aloud (3 steps)
    WalkthroughStep {
        chapter_idx: 8,
        title: "Full-Screen Presentation Stage",
        body: "Press F5 to launch Present Mode with crisp slide navigation and an optional Presenter View for talks and lectures.",
        shortcut: Some("F5"),
        region: SpotlightRegion::ModeSwitcher,
        try_action: Some(("Switch to Present Mode", CommandId::Mode(Mode::Present))),
    },
    WalkthroughStep {
        chapter_idx: 8,
        title: "Laser Pointer, Spotlight & Whiteboard",
        body: "Use Alt+L for a live laser dot, Alt+O for a focus spotlight, B or W to blank the screen, and Alt+W for an instant whiteboard.",
        shortcut: Some("Alt+L"),
        region: SpotlightRegion::CenterCanvas,
        try_action: None,
    },
    WalkthroughStep {
        chapter_idx: 8,
        title: "Built-In Read Aloud",
        body: "Listen to any PDF or book hands-free with adjustable reading speed and your system's native voices.",
        shortcut: None,
        region: SpotlightRegion::ContextToolbar,
        try_action: Some(("Toggle Read Aloud", CommandId::ReadAloud)),
    },
    // Chapter 10: Settings & customization (3 steps)
    WalkthroughStep {
        chapter_idx: 9,
        title: "Dedicated Settings Sections",
        body: "Press Ctrl+, anytime to configure General preferences, Appearance, Annotations & ink, Shortcuts, and the dedicated Dictionary section.",
        shortcut: Some("Ctrl+,"),
        region: SpotlightRegion::SettingsButton,
        try_action: Some(("Open Settings", CommandId::OpenSettings)),
    },
    WalkthroughStep {
        chapter_idx: 9,
        title: "Live Color Coding & PDF Highlight Toggles",
        body: "Turn Color-coded dictionary text, PDF page word highlights, and Word Wise hints on or off immediately, and tune font family, size, and line spacing.",
        shortcut: Some("Ctrl+,"),
        region: SpotlightRegion::SettingsButton,
        try_action: Some(("Open Settings", CommandId::OpenSettings)),
    },
    WalkthroughStep {
        chapter_idx: 9,
        title: "Offline .edp Packs & Portable Backups",
        body: "Expand the compact 2-column Installed offline packs grid to toggle any .edp pack, set a custom pack directory, or export/import saved word backups.",
        shortcut: Some("Ctrl+,"),
        region: SpotlightRegion::SettingsButton,
        try_action: Some(("Open Settings", CommandId::OpenSettings)),
    },
];

/// Returns the first global step index belonging to `chapter_idx` (clamped safely).
#[must_use]
pub(crate) fn chapter_first_step(chapter_idx: usize) -> usize {
    WALKTHROUGH_STEPS
        .iter()
        .position(|s| s.chapter_idx == chapter_idx)
        .unwrap_or(0)
}

/// Returns `(local_index, local_total)` for `global_idx` within its chapter.
#[must_use]
pub(crate) fn chapter_local_progress(global_idx: usize) -> (usize, usize) {
    let clamped = global_idx.min(WALKTHROUGH_STEPS.len().saturating_sub(1));
    let ch = WALKTHROUGH_STEPS[clamped].chapter_idx;
    let mut before = 0_usize;
    let mut total = 0_usize;
    for (idx, step) in WALKTHROUGH_STEPS.iter().enumerate() {
        if step.chapter_idx == ch {
            if idx < clamped {
                before += 1;
            }
            total += 1;
        }
    }
    (before, total.max(1))
}

fn adaptive(light: u32, dark: u32) -> AdaptiveColor {
    AdaptiveColor::new(rgb(light), rgb(dark))
}

/// Renders the native full-window Interactive Spotlight Walkthrough overlay and end-of-tour toast.
pub(crate) fn walkthrough_overlay(
    state: Onboarding,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || state.is_walkthrough_open(),
            move || {
                let top_menu_open = signal(false);
                let card_chapters_open = signal(false);
                let dismiss_menus = move || {
                    top_menu_open.set(false);
                    card_chapters_open.set(false);
                };

                let in_overlay = KeyOptions {
                    when: When::Always,
                    ..KeyOptions::default()
                };
                on_key_with("escape", in_overlay, move |_| {
                    if top_menu_open.get_untracked() || card_chapters_open.get_untracked() {
                        dismiss_menus();
                    } else if untracked(|| state.is_walkthrough_toast_visible()) {
                        state.dismiss_walkthrough_toast();
                    } else {
                        dismiss_menus();
                        state.close_walkthrough(false);
                    }
                });
                on_key_with("right", in_overlay, move |_| {
                    dismiss_menus();
                    state.step_walkthrough_next();
                });
                on_key_with("left", in_overlay, move |_| {
                    dismiss_menus();
                    state.step_walkthrough_prev();
                });

                dynamic(move || {
                    let step_idx = state
                        .walkthrough_step_index()
                        .unwrap_or(0)
                        .min(WALKTHROUGH_STEPS.len() - 1);
                    let step = WALKTHROUGH_STEPS[step_idx];
                    let chapter = WALKTHROUGH_CHAPTERS[step.chapter_idx];
                    let (local_idx, local_total) = chapter_local_progress(step_idx);
                    let is_first = step_idx == 0;
                    let is_last = step_idx + 1 == WALKTHROUGH_STEPS.len();
                    let at_chapter_start = local_idx == 0;
                    let top_open = top_menu_open.get();
                    let card_menu_open = card_chapters_open.get();

                    // Top Sticky Walkthrough Control Bar (mirrors reference video & HTML prototype)
                    let practice_strip = view()
                        .w_full()
                        .px_4()
                        .py(px(5.0))
                        .bg(adaptive(0xFFFBEB, 0x451A03))
                        .border_b_1()
                        .border_b_color(adaptive(0xFDE68A, 0x92400E))
                        .items_center()
                        .child(
                            text("Interactive walkthrough: use Previous / Next or Left / Right arrows, jump to any chapter below, or press Esc to close.")
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(adaptive(0x92400E, 0xFDE68A)),
                        );

                    let top_chapter_label = format!(
                        "{}. {}  v",
                        chapter.number, chapter.title
                    );
                    let control_bar = view()
                        .w_full()
                        .px_4()
                        .py(px(8.0))
                        .bg(move || theme().popover)
                        .border_b_1()
                        .border_b_color(move || theme().border)
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    text("EcclesiaPDF interactive walkthrough")
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(
                                    view()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded(px(99.0))
                                        .bg(adaptive(0xEEF2FF, 0x312E81))
                                        .child(
                                            text(format!(
                                                "{} Chapters / {} Steps",
                                                WALKTHROUGH_CHAPTERS.len(),
                                                WALKTHROUGH_STEPS.len()
                                            ))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(adaptive(0x4338CA, 0xE0E7FF)),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    button()
                                        .on_press(move || {
                                            card_chapters_open.set(false);
                                            top_menu_open.update(|o| *o = !*o);
                                        })
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().background)
                                        .child(
                                            text(top_chapter_label)
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || theme().foreground),
                                        ),
                                )
                                .child(
                                    button()
                                        .disabled(at_chapter_start)
                                        .on_press(move || {
                                            if !at_chapter_start {
                                                dismiss_menus();
                                                state.jump_walkthrough_chapter(step.chapter_idx);
                                            }
                                        })
                                        .px(px(11.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(move || {
                                            if at_chapter_start {
                                                theme().muted
                                            } else {
                                                adaptive(0x4338CA, 0x4F46E5)
                                            }
                                        })
                                        .child(
                                            text("Restart chapter")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    if at_chapter_start {
                                                        theme().muted_foreground
                                                    } else {
                                                        adaptive(0xFFFFFF, 0xFFFFFF)
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    button()
                                        .on_press(move || {
                                            dismiss_menus();
                                            state.jump_walkthrough_step(0);
                                        })
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().background)
                                        .child(
                                            text("From the beginning")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || theme().foreground),
                                        ),
                                )
                                .child(
                                    button()
                                        .on_press(move || {
                                            dismiss_menus();
                                            state.close_walkthrough(false);
                                        })
                                        .px(px(9.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().background)
                                        .child(
                                            text("Exit")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        );

                    // Top chapter dropdown list (when open): scrollable and right-clamped so it
                    // stays fully visible on 720p and narrow windows.
                    let top_dropdown = if top_open {
                        let list = WALKTHROUGH_CHAPTERS.iter().enumerate().fold(
                            view().w_full().p(px(6.0)).gap(px(2.0)),
                            |col, (idx, ch)| {
                                let active = idx == step.chapter_idx;
                                col.child(
                                    button()
                                        .on_press(move || {
                                            dismiss_menus();
                                            state.jump_walkthrough_chapter(idx);
                                        })
                                        .w_full()
                                        .px(px(9.0))
                                        .py(px(6.0))
                                        .rounded(px(6.0))
                                        .bg(move || {
                                            if active {
                                                adaptive(0xEEF2FF, 0x312E81)
                                            } else {
                                                theme().popover
                                            }
                                        })
                                        .child(
                                            text(format!("{}. {}", ch.number, ch.title))
                                                .text_size(px(12.0))
                                                .font_weight(if active {
                                                    FontWeight::BOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(move || {
                                                    if active {
                                                        adaptive(0x4338CA, 0xE0E7FF)
                                                    } else {
                                                        theme().popover_foreground
                                                    }
                                                }),
                                        ),
                                )
                            },
                        );
                        view()
                            .absolute()
                            .top(px(76.0))
                            .left(px(12.0))
                            .right(px(12.0))
                            .items_end()
                            .pointer_events(PointerEvents::BoxNone)
                            .child(
                                view()
                                    .pointer_events(PointerEvents::Auto)
                                    .max_w(px(300.0))
                                    .w_full()
                                    .rounded(px(10.0))
                                    .border_1()
                                    .border_color(move || theme().border)
                                    .bg(move || theme().popover)
                                    .overflow_hidden()
                                    .child(crate::scroll_bar::popup_scroll(list).max_h(px(320.0))),
                            )
                    } else {
                        view()
                    };

                    // 4-strip live spotlight scrim over the window below the sticky header
                    let (cx, cy, cw, ch_h) = step.region.cutout_pct();
                    let right_x = (cx + cw).min(1.0);
                    let bottom_y = (cy + ch_h).min(1.0);
                    let scrim_bg = Hsla::from(rgb(0x0F172A)).alpha(0.54);

                    let mut spotlight_layer = view()
                        .relative()
                        .flex_1()
                        .w_full()
                        .child(
                            // Top scrim strip
                            view()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .top(px(0.0))
                                .h(relative(cy))
                                .bg(scrim_bg)
                                .focusable(false)
                                .on_press(dismiss_menus),
                        )
                        .child(
                            // Bottom scrim strip
                            view()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .top(relative(bottom_y))
                                .bottom(px(0.0))
                                .bg(scrim_bg)
                                .focusable(false)
                                .on_press(dismiss_menus),
                        )
                        .child(
                            // Left scrim strip beside cutout
                            view()
                                .absolute()
                                .left(px(0.0))
                                .top(relative(cy))
                                .w(relative(cx))
                                .h(relative(ch_h))
                                .bg(scrim_bg)
                                .focusable(false)
                                .on_press(dismiss_menus),
                        )
                        .child(
                            // Right scrim strip beside cutout
                            view()
                                .absolute()
                                .left(relative(right_x))
                                .right(px(0.0))
                                .top(relative(cy))
                                .h(relative(ch_h))
                                .bg(scrim_bg)
                                .focusable(false)
                                .on_press(dismiss_menus),
                        )
                        .child(
                            // Glowing spotlight cutout frame (transparent center, crisp border)
                            view()
                                .absolute()
                                .left(relative(cx))
                                .top(relative(cy))
                                .w(relative(cw))
                                .h(relative(ch_h))
                                .rounded(px(10.0))
                                .border_2()
                                .border_color(adaptive(0x4338CA, 0x818CF8))
                                .pointer_events(PointerEvents::None),
                        );

                    if top_open || card_menu_open {
                        spotlight_layer = spotlight_layer.child(
                            view()
                                .absolute()
                                .inset_0()
                                .focusable(false)
                                .on_press(dismiss_menus),
                        );
                    }

                    // Anchored Callout Card
                    let dots = (0..local_total).fold(
                        view().flex_row().items_center().gap(px(4.0)),
                        |row, i| {
                            let active = i == local_idx;
                            row.child(
                                view()
                                    .w(px(if active { 14.0 } else { 6.0 }))
                                    .h(px(6.0))
                                    .rounded(px(99.0))
                                    .bg(if active {
                                        adaptive(0x4338CA, 0x818CF8)
                                    } else {
                                        adaptive(0xCBD5E1, 0x475569)
                                    }),
                            )
                        },
                    );

                    let mut card_body = view()
                        .pointer_events(PointerEvents::Auto)
                        .max_w(px(450.0))
                        .w_full()
                        .p(px(18.0))
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().popover)
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    text(format!(
                                        "Chapter {} of {}: {}",
                                        chapter.number,
                                        WALKTHROUGH_CHAPTERS.len(),
                                        chapter.title
                                    ))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(adaptive(0x4338CA, 0xA5B4FC)),
                                )
                                .child(
                                    button()
                                        .accessibility_label(String::from(
                                            "Close interactive walkthrough",
                                        ))
                                        .on_press(move || {
                                            dismiss_menus();
                                            state.close_walkthrough(false);
                                        })
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .child(
                                            text("x")
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    text(step.title)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().popover_foreground),
                                )
                                .child(if let Some(key) = step.shortcut {
                                    view()
                                        .flex_shrink(0.0)
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().muted)
                                        .child(
                                            text(key)
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || theme().foreground),
                                        )
                                } else {
                                    view()
                                }),
                        )
                        .child(
                            text(step.body)
                                .text_size(px(13.5))
                                .line_height(px(20.5))
                                .text_color(move || theme().muted_foreground),
                        );

                    if let Some((action_label, cmd)) = step.try_action {
                        card_body = card_body.child(
                            view().flex_row().child(
                                button()
                                    .on_press(move || {
                                        dismiss_menus();
                                        state.close_walkthrough(false);
                                        run(cmd);
                                    })
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(adaptive(0xC7D2FE, 0x6366F1))
                                    .bg(adaptive(0xEEF2FF, 0x312E81))
                                    .child(
                                        text(format!("Try it now: {action_label}"))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(adaptive(0x4338CA, 0xE0E7FF)),
                                    ),
                            ),
                        );
                    }

                    // Inline Chapters jumper panel inside the card when toggled
                    if card_menu_open {
                        let ch_list = WALKTHROUGH_CHAPTERS.iter().enumerate().fold(
                            view()
                                .p(px(6.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().muted)
                                .gap(px(2.0)),
                            |col, (idx, ch)| {
                                let active = idx == step.chapter_idx;
                                col.child(
                                    button()
                                        .on_press(move || {
                                            dismiss_menus();
                                            state.jump_walkthrough_chapter(idx);
                                        })
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(5.0))
                                        .bg(move || {
                                            if active {
                                                adaptive(0xEEF2FF, 0x312E81)
                                            } else {
                                                theme().muted
                                            }
                                        })
                                        .child(
                                            text(format!(
                                                "{}. {} - {}",
                                                ch.number, ch.title, ch.summary
                                            ))
                                            .text_size(px(11.5))
                                            .font_weight(if active {
                                                FontWeight::BOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(move || {
                                                if active {
                                                    adaptive(0x4338CA, 0xE0E7FF)
                                                } else {
                                                    theme().foreground
                                                }
                                            }),
                                        ),
                                )
                            },
                        );
                        card_body = card_body.child(
                            crate::scroll_bar::popup_scroll(ch_list).max_h(px(180.0)),
                        );
                    }

                    // Card Footer: dots + Step N of 37 | Chapters | Previous | Next/Finish
                    let footer = view()
                        .pt(px(10.0))
                        .border_t_1()
                        .border_t_color(move || theme().border)
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(dots)
                                .child(
                                    text(format!(
                                        "Step {} of {}",
                                        step_idx + 1,
                                        WALKTHROUGH_STEPS.len()
                                    ))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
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
                                            top_menu_open.set(false);
                                            card_chapters_open.update(|o| *o = !*o);
                                        })
                                        .px(px(9.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().background)
                                        .child(
                                            text("Chapters")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || theme().muted_foreground),
                                        ),
                                )
                                .child(
                                    button()
                                        .disabled(is_first)
                                        .on_press(move || {
                                            if !is_first {
                                                dismiss_menus();
                                                state.step_walkthrough_prev();
                                            }
                                        })
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().background)
                                        .child(
                                            text("Previous")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(move || {
                                                    if is_first {
                                                        theme().border
                                                    } else {
                                                        theme().foreground
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    button()
                                        .on_press(move || {
                                            dismiss_menus();
                                            if is_last {
                                                state.close_walkthrough(true);
                                            } else {
                                                state.step_walkthrough_next();
                                            }
                                        })
                                        .px(px(13.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(adaptive(0x4338CA, 0x4F46E5))
                                        .child(
                                            text(if is_last { "Finish" } else { "Next" })
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(adaptive(0xFFFFFF, 0xFFFFFF)),
                                        ),
                                ),
                        );

                    card_body = card_body.child(footer);

                    let positioned_card = match step.region.card_position() {
                        CardPosition::BelowCenter => view()
                            .absolute()
                            .top(relative((bottom_y + 0.03).min(0.55)))
                            .left(px(0.0))
                            .right(px(0.0))
                            .px(px(16.0))
                            .items_center()
                            .pointer_events(PointerEvents::BoxNone)
                            .child(card_body),
                        CardPosition::RightOfLeft => view()
                            .absolute()
                            .top(relative(0.24))
                            .left(relative((right_x + 0.03).min(0.45)))
                            .right(px(16.0))
                            .items_start()
                            .pointer_events(PointerEvents::BoxNone)
                            .child(card_body),
                        CardPosition::LeftOfRight => view()
                            .absolute()
                            .top(relative(0.24))
                            .left(px(16.0))
                            .right(relative((1.0 - cx + 0.03).min(0.45)))
                            .items_end()
                            .pointer_events(PointerEvents::BoxNone)
                            .child(card_body),
                        CardPosition::BottomCenter => view()
                            .absolute()
                            .bottom(px(28.0))
                            .left(px(0.0))
                            .right(px(0.0))
                            .px(px(16.0))
                            .items_center()
                            .pointer_events(PointerEvents::BoxNone)
                            .child(card_body),
                    };

                    view()
                        .role(AccessibilityRole::Dialog)
                        .label("EcclesiaPDF Interactive Walkthrough")
                        .size_full()
                        .child(practice_strip)
                        .child(control_bar)
                        .child(spotlight_layer.child(positioned_card))
                        .child(top_dropdown)
                })
            },
        ))
        .child(when(
            move || state.is_walkthrough_toast_visible(),
            move || {
                let in_toast = KeyOptions {
                    when: When::Always,
                    ..KeyOptions::default()
                };
                on_key_with("escape", in_toast, move |_| {
                    state.dismiss_walkthrough_toast();
                });

                view()
                    .absolute()
                    .bottom(px(24.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .px(px(16.0))
                    .items_center()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(
                        view()
                            .pointer_events(PointerEvents::Auto)
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .py(px(10.0))
                            .rounded(px(10.0))
                            .bg(adaptive(0x0F172A, 0x1E293B))
                            .border_1()
                            .border_color(adaptive(0x334155, 0x475569))
                            .child(
                                text("You reached the end of the walkthrough. Open Help -> Interactive Walkthrough anytime to tour again.")
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(adaptive(0xF8FAFC, 0xF8FAFC)),
                            )
                            .child(
                                button()
                                    .accessibility_label(String::from(
                                        "Dismiss walkthrough notice",
                                    ))
                                    .on_press(move || state.dismiss_walkthrough_toast())
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .child(
                                        text("x")
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(adaptive(0x94A3B8, 0x94A3B8)),
                                    ),
                            ),
                    )
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walkthrough_covers_all_ten_chapters_and_step_progress_is_contiguous() {
        assert_eq!(WALKTHROUGH_CHAPTERS.len(), 10);
        assert_eq!(WALKTHROUGH_STEPS.len(), 37);
        for ch in 0..WALKTHROUGH_CHAPTERS.len() {
            let first = chapter_first_step(ch);
            assert_eq!(WALKTHROUGH_STEPS[first].chapter_idx, ch);
            let (local_idx, total) = chapter_local_progress(first);
            assert_eq!(local_idx, 0);
            assert!(total >= 3);
        }
        let (last_local, last_total) = chapter_local_progress(WALKTHROUGH_STEPS.len() - 1);
        assert_eq!(last_local + 1, last_total);
    }

    #[test]
    fn spotlight_cutouts_stay_within_normalized_bounds() {
        for step in &WALKTHROUGH_STEPS {
            let (x, y, w, h) = step.region.cutout_pct();
            assert!((0.0..=1.0).contains(&x));
            assert!((0.0..=1.0).contains(&y));
            assert!(w > 0.0 && x + w <= 1.01);
            assert!(h > 0.0 && y + h <= 1.01);
        }
    }
}
