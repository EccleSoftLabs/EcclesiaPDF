//! Exhaustive headless verification of every icon on the Read, Annotate, and Write toolbars
//! (including Favourite Pens):
//! 1. Every selectable tool / toggle icon turns pressed on 1st click and cleanly unselects on 2nd click.
//! 2. Selecting Tool B while Tool A is active cleanly unselects Tool A (mutual exclusion across
//!    Favourite Pens, Erasers, Lasso, Tape, Eyedropper, Shapes, Click-to-place tools, Sticky Markup,
//!    BlockSelect, Snapshot, and MeasureTool).
//! 3. Pressing Escape (`LeaveModes`) or switching modes clears active pointer tools with zero leaks.
//! 4. Exhaustive toolbar inventory assertions account for every rendered icon (toggles and non-toggle
//!    modal/one-shot buttons alike) on Read, Annotate, and Write so no toolbar icon can ever be skipped.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Serializes the 4 headless tests in this binary because `ecclesia_app::settings::shared()` is
/// process-global and each test switches the shared `toolbar.mode`.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_guard() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

use nsh_core::geometry::{px, size};
use nsh_core::{AccessibilityRole, Checked, NodeId};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

const DIALOG_WAIT: Duration = Duration::from_secs(5);
const MODE_TOOLBAR_SELECTOR: &str = "role:toolbar[Mode and tools]";
const MODE_NAMES: [&str; 6] = ["Read", "Annotate", "Write", "Study", "Present", "Markdown"];

/// Exact ordered `test_id` inventory of the Read toolbar (`default_words(Mode::Read)` plus the
/// inline `toolbar.zoom_box` between `view.zoom_out` and `view.zoom_in`).
const READ_TOOLBAR_IDS: &[&str] = &[
    "view.zoom_out",
    "toolbar.zoom_box",
    "view.zoom_in",
    "view.fit_width",
    "view.fit_page",
    "view.layout_single",
    "view.layout_facing",
    "view.toggle_continuous",
    "find.open",
    "library.open",
    "view.reflow_mode",
    "view.bionic_reading",
    "view.reading_theme",
    "tools.snapshot",
    "tools.visual_search",
    "document.attachments",
    "tools.ocr",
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
    "workspace.live_relay",
    "tools.plugins",
    "view.full_screen",
];

/// Every toggle (`choice_button`) on the Read toolbar.
const READ_TOGGLE_IDS: &[&str] = &[
    "view.toggle_continuous",
    "find.open",
    "view.reflow_mode",
    "view.bionic_reading",
    "view.reading_theme",
    "tools.snapshot",
    "view.cad_mode",
];

/// Exact ordered `test_id` inventory of the Annotate toolbar (`default_words(Mode::Annotate)`).
const ANNOTATE_TOOLBAR_IDS: &[&str] = &[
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
    "document.redact",
    "document.edit_content",
    "document.bates_headers",
    "document.security",
    "file.export_convert",
    "annotate.cut",
    "annotate.paste",
    "annotate.delete",
    "bookmark.add",
    "outline.add",
    "outline.generate",
    "outline.import_export",
    "edit.undo",
    "edit.redo",
];

/// Every direct pointer-tool toggle on the Annotate toolbar (Sticky Markup, BlockSelect,
/// Click-to-place, and Shapes). Mutually exclusive with each other and with `annotate.measure`.
const ANNOTATE_POINTER_TOOLS: &[&str] = &[
    "markup.highlight",
    "markup.underline",
    "markup.squiggly",
    "markup.strikeout",
    "markup.replace",
    "markup.insert",
    "annotate.note",
    "annotate.block_select",
    "annotate.sticky",
    "annotate.text_box",
    "annotate.typewriter",
    "annotate.callout",
    "annotate.stamp",
    "annotate.line",
    "annotate.arrow",
    "annotate.rectangle",
    "annotate.ellipse",
    "annotate.polygon",
    "annotate.polyline",
    "annotate.cloud",
    "annotate.regular_polygon",
    "annotate.star",
];

/// Every toggle (`choice_button`) on the Annotate toolbar (pointer tools + Measure + Margin Notes +
/// Annotation List).
const ANNOTATE_TOGGLE_IDS: &[&str] = &[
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
    "annotate.margin_notes",
    "annotate.list",
    "annotate.measure",
];

/// Exact ordered `test_id` inventory of the Write toolbar (`default_words(Mode::Write)`).
/// The Atelier Studio Favourite Pens rack (Eraser, 7 default pens + 7 Customize pen badges,
/// Laser pointer, Add pen or tool, Panning hand, Ruler, Shapes, Automatic shapes, Ink to text,
/// and Ink to math) renders immediately before these items.
const WRITE_TOOLBAR_IDS: &[&str] = &[
    "ink.eraser_stroke",
    "ink.eraser_area",
    "ink.eraser_highlighter",
    "ink.lasso",
    "ink.tape",
    "ink.ruler",
    "ink.protractor",
    "ink.compass",
    "ink.zoom_pad",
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
    "edit.undo",
    "edit.redo",
];

/// Mutually exclusive pointer tools on the Write toolbar (excluding the 7 Atelier Favourite Pens
/// and the studio Laser pointer, which share the same mutual-exclusion group in `favorites_bar`).
const WRITE_POINTER_TOOLS: &[&str] = &[
    "ink.eraser_stroke",
    "ink.eraser_area",
    "ink.eraser_highlighter",
    "ink.lasso",
    "ink.tape",
    "ink.eyedropper",
];

/// Non-`test_id` buttons inside `role:toolbar[Mode and tools]` on the Write toolbar:
/// 1 (`All Tools`) + 1 (`Eraser`) + 7 default Favourite Pens + 7 (`Customize pen` chevrons)
/// + 1 (`Laser pointer`) + 1 (`Laser pointer options` chevron) + 1 (`Add pen or tool`)
/// + 1 (`Panning hand`) + 1 (`Ruler`) + 1 (`Shapes`) + 1 (`Automatic shapes`)
/// + 1 (`Ink to text`) + 1 (`Ink to math`).
const WRITE_EXTRA_NON_TESTID_BUTTONS: usize = 25;

/// Mutually exclusive drawing-guide toggles on the Write toolbar.
const WRITE_GUIDE_TOOLS: &[&str] = &["ink.ruler", "ink.protractor", "ink.compass"];

/// Every `test_id` toggle (`choice_button`) on the Write toolbar.
const WRITE_TOGGLE_IDS: &[&str] = &[
    "ink.eraser_stroke",
    "ink.eraser_area",
    "ink.eraser_highlighter",
    "ink.lasso",
    "ink.tape",
    "ink.ruler",
    "ink.protractor",
    "ink.compass",
    "ink.zoom_pad",
    "ink.eyedropper",
];

/// Starts the headless app in a wide viewport (`2800 x 900`) so every icon on Read, Annotate,
/// and Write renders in view without clipping, opens `tests/corpus/zlib-manual.pdf`, and starts
/// cleanly in Read mode.
fn open_sample_doc() -> Headless {
    let mut config = EngineConfig::new(ecclesia_app::root());
    config.viewport = size(px(2800.0), px(900.0));
    let mut app = Headless::start(config).expect("app starts");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
    app.on_open_dialog(vec![file]).expect("open dialog answers");
    app.press_key("mod+o").expect("Ctrl+O");
    app.wait_for("zlib-manual.pdf")
        .expect("sample PDF opens in a tab");
    app.wait_for(MODE_TOOLBAR_SELECTOR)
        .expect("mode toolbar renders");
    switch_mode(&mut app, "Read", "view.zoom_in");
    app
}

fn switch_mode(app: &mut Headless, mode_label: &str, expected_tool_id: &str) {
    app.press(&format!("label:{mode_label}"))
        .unwrap_or_else(|e| panic!("switch to `{mode_label}` mode: {e}"));
    app.wait_for(&format!("id:{expected_tool_id}"))
        .unwrap_or_else(|e| panic!("wait for `{expected_tool_id}` in `{mode_label}` mode: {e}"));
    app.settle();
}

fn tool_selector(id: &str) -> String {
    if id == "toolbar.zoom_box" {
        format!("id:{id}")
    } else {
        format!("id:{id} >> role:button")
    }
}

fn press_tool(app: &mut Headless, id: &str) {
    let sel = tool_selector(id);
    app.press(&sel)
        .unwrap_or_else(|e| panic!("press toolbar button `{id}` ({sel}): {e}"));
    app.settle();
}

fn press_label(app: &mut Headless, label: &str) {
    let sel = format!("label:{label}");
    app.press(&sel)
        .unwrap_or_else(|e| panic!("press `{label}` ({sel}): {e}"));
    app.settle();
}

fn tool_pressed(app: &Headless, id: &str) -> Option<Checked> {
    let sel = tool_selector(id);
    app.screen()
        .accessibility_state(&sel)
        .unwrap_or_else(|e| panic!("read accessibility state for `{id}` ({sel}): {e}"))
        .pressed
}

fn label_pressed(app: &Headless, label: &str) -> Option<Checked> {
    let sel = format!("label:{label}");
    app.screen()
        .accessibility_state(&sel)
        .unwrap_or_else(|e| panic!("read accessibility state for `{label}` ({sel}): {e}"))
        .pressed
}

fn label_selected(app: &Headless, label: &str) -> bool {
    let sel = format!("label:{label}");
    app.screen()
        .selected(&sel)
        .unwrap_or_else(|e| panic!("read selected state for `{label}` ({sel}): {e}"))
}

fn assert_tool_pressed(app: &Headless, id: &str, expected: bool, context: &str) {
    let want = if expected {
        Checked::True
    } else {
        Checked::False
    };
    let got = tool_pressed(app, id);
    assert_eq!(
        got,
        Some(want),
        "toolbar toggle `{id}` expected pressed={expected} ({context}), got {got:?}"
    );
}

fn assert_label_pressed(app: &Headless, label: &str, expected: bool, context: &str) {
    let want = if expected {
        Checked::True
    } else {
        Checked::False
    };
    let got = label_pressed(app, label);
    assert_eq!(
        got,
        Some(want),
        "toolbar toggle `{label}` expected pressed={expected} ({context}), got {got:?}"
    );
}

fn assert_label_selected(app: &Headless, label: &str, expected: bool, context: &str) {
    let got = label_selected(app, label);
    assert_eq!(
        got, expected,
        "toolbar button `{label}` expected selected={expected} ({context}), got {got}"
    );
}

/// Snapshot of a rendered button's accessibility properties inside `role:toolbar[Mode and tools]`.
#[derive(Debug, Clone)]
struct ToolbarButtonInfo {
    label: Option<String>,
    selected: bool,
    pressed: Option<Checked>,
    disabled: bool,
}

/// Collects every non-hidden descendant `test_id` inside `role:toolbar[Mode and tools]` in
/// layout tree order.
fn rendered_toolbar_test_ids(app: &Headless) -> Vec<String> {
    let toolbar_id = app
        .screen()
        .id(MODE_TOOLBAR_SELECTOR)
        .expect("mode toolbar node id");
    let mut subtree: HashSet<NodeId> = HashSet::new();
    subtree.insert(toolbar_id);
    let mut ids = Vec::new();
    for node in app.screen().layout_nodes() {
        if subtree.contains(&node.parent) {
            subtree.insert(node.id);
            if !node.hidden
                && let Some(tid) = node.test_id.as_deref()
            {
                ids.push(tid.to_owned());
            }
        }
    }
    ids
}

/// Collects accessibility metadata for every button inside `role:toolbar[Mode and tools]` in
/// left-to-right tree order.
fn collect_toolbar_buttons(app: &Headless) -> Vec<ToolbarButtonInfo> {
    let root = app
        .screen()
        .accessibility(Some(MODE_TOOLBAR_SELECTOR))
        .expect("valid mode toolbar selector")
        .expect("mode toolbar is rendered");
    let mut out = Vec::new();
    let mut stack = vec![&root];
    while let Some(node) = stack.pop() {
        if node.role == Some(AccessibilityRole::Button) {
            out.push(ToolbarButtonInfo {
                label: node.label.clone(),
                selected: node.selected,
                pressed: node.pressed,
                disabled: node.disabled,
            });
        }
        for child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// Verifies the exhaustive toolbar inventory for a mode:
/// - Exact ordered list of rendered `test_id`s matches `expected_ids` (no skipped or extra icons).
/// - Every ID in `expected_toggles` is rendered as an enabled toggle (`pressed: Some(...)`).
/// - Every other ID in `expected_ids` is rendered as an enabled non-toggle (`pressed: None`).
/// - The intentional `All Tools` hub button renders enabled inside `mode_bar`.
/// - The total number of rendered buttons inside `role:toolbar[Mode and tools]` equals
///   `6 (mode switcher) + extra_non_testid_buttons + expected_ids.len()`.
fn assert_toolbar_inventory(
    app: &Headless,
    mode: &str,
    expected_ids: &[&str],
    expected_toggles: &[&str],
    extra_non_testid_buttons: usize,
) {
    let actual_ids = rendered_toolbar_test_ids(app);
    let expected_vec: Vec<String> = expected_ids.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        actual_ids, expected_vec,
        "{mode} toolbar rendered test_ids diverged from exhaustive inventory"
    );

    let toggle_set: HashSet<&str> = expected_toggles.iter().copied().collect();
    for &toggle_id in expected_toggles {
        assert!(
            expected_ids.contains(&toggle_id),
            "{mode} expected toggle `{toggle_id}` missing from expected_ids"
        );
    }

    for &id in expected_ids {
        let sel = tool_selector(id);
        let enabled = app
            .screen()
            .enabled(&sel)
            .unwrap_or_else(|e| panic!("{mode} button `{id}` enabled check failed: {e}"));
        assert!(
            enabled,
            "{mode} toolbar button `{id}` should be enabled with a PDF open"
        );
        let pressed = tool_pressed(app, id);
        if toggle_set.contains(id) {
            assert!(
                pressed.is_some(),
                "{mode} toolbar toggle `{id}` should report pressed=Some(..), got None"
            );
        } else {
            assert_eq!(
                pressed, None,
                "{mode} non-toggle button `{id}` unexpectedly reported pressed={pressed:?}"
            );
        }
    }

    let buttons = collect_toolbar_buttons(app);
    assert!(
        buttons
            .iter()
            .any(|b| b.label.as_deref() == Some("All Tools") && !b.disabled && b.pressed.is_none()),
        "{mode} toolbar should include the enabled non-toggle `All Tools` button"
    );
    let expected_button_count = MODE_NAMES.len() + extra_non_testid_buttons + expected_ids.len();
    assert_eq!(
        buttons.len(),
        expected_button_count,
        "{mode} toolbar button count mismatch ({} mode toggles + {extra_non_testid_buttons} extra + {} command buttons)",
        MODE_NAMES.len(),
        expected_ids.len()
    );
}

/// Discovers the 7 default Atelier Studio Favourite Pen labels rendered at the start of the Write
/// toolbar (including the Cosmic Nebula effect pen), their 7 `"Customize pen"` sub-buttons, and
/// all surrounding Atelier Studio controls (`Eraser`, `Laser pointer`, `Add pen or tool`,
/// `Panning hand`, `Ruler`, `Shapes`, `Automatic shapes`, `Ink to text`, `Ink to math`).
fn discover_favorite_pen_labels(app: &Headless) -> Vec<String> {
    let buttons = collect_toolbar_buttons(app);
    let labels: Vec<String> = buttons
        .iter()
        .filter_map(|info| {
            let label = info.label.as_deref()?;
            if info.pressed.is_none()
                && !MODE_NAMES.contains(&label)
                && label.contains(", ")
                && label.ends_with(" pt")
            {
                assert!(
                    !info.disabled,
                    "favourite pen `{label}` should be enabled on Write toolbar"
                );
                Some(label.to_owned())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        labels.len(),
        7,
        "expected 7 default Atelier Favourite Pens on Write toolbar, found: {labels:?}"
    );
    assert!(
        labels[0].starts_with("Fountain pen, #"),
        "pen 0 should be Fountain pen, got `{}`",
        labels[0]
    );
    assert!(
        labels[1].starts_with("Ballpoint pen, #"),
        "pen 1 should be Sapphire Ballpoint pen, got `{}`",
        labels[1]
    );
    assert!(
        labels[2].starts_with("Ballpoint pen, #"),
        "pen 2 should be Crimson Ballpoint pen, got `{}`",
        labels[2]
    );
    assert!(
        labels[3].starts_with("Ballpoint pen, Cosmic Nebula,"),
        "pen 3 should be Cosmic Nebula effect Ballpoint pen, got `{}`",
        labels[3]
    );
    assert!(
        labels[4].starts_with("Highlighter pen, #"),
        "pen 4 should be Highlighter pen, got `{}`",
        labels[4]
    );
    assert!(
        labels[5].starts_with("Brush, #"),
        "pen 5 should be Brush, got `{}`",
        labels[5]
    );
    assert!(
        labels[6].starts_with("Pencil, #"),
        "pen 6 should be Pencil, got `{}`",
        labels[6]
    );

    // Each of the 7 Atelier pen slots carries an enabled `"Customize pen"` chevron sub-button.
    let customize_count = buttons
        .iter()
        .filter(|b| {
            b.label.as_deref() == Some("Customize pen") && b.pressed.is_none() && !b.disabled
        })
        .count();
    assert_eq!(
        customize_count, 7,
        "expected 7 enabled `Customize pen` sub-buttons on Write toolbar, found {customize_count}"
    );

    // Atelier studio toggles (`pressed: Some(..)`)
    for studio_toggle in ["Eraser", "Panning hand", "Ruler", "Automatic shapes"] {
        assert!(
            label_pressed(app, studio_toggle).is_some(),
            "Atelier studio toggle `{studio_toggle}` should report pressed=Some(..)"
        );
        assert!(
            app.screen()
                .enabled(&format!("label:{studio_toggle}"))
                .unwrap_or_else(|e| panic!("valid `{studio_toggle}` selector: {e}")),
            "Atelier studio toggle `{studio_toggle}` should be enabled"
        );
    }

    // Atelier studio Laser pointer slot (uses `selected`, matching the 7 pen slots, paired with
    // its `Laser pointer options` chevron sub-button).
    assert!(
        app.screen()
            .enabled("label:Laser pointer")
            .expect("valid `Laser pointer` selector"),
        "Atelier studio `Laser pointer` should be enabled"
    );
    assert!(
        app.screen()
            .enabled("label:Laser pointer options")
            .expect("valid `Laser pointer options` selector"),
        "Atelier studio `Laser pointer options` chevron should be enabled"
    );

    // Atelier studio non-toggle popover triggers & action buttons (`pressed: None`)
    for studio_button in ["Add pen or tool", "Shapes", "Ink to text", "Ink to math"] {
        assert_eq!(
            label_pressed(app, studio_button),
            None,
            "Atelier studio button `{studio_button}` should be a non-toggle button"
        );
        assert!(
            app.screen()
                .enabled(&format!("label:{studio_button}"))
                .unwrap_or_else(|e| panic!("valid `{studio_button}` selector: {e}")),
            "Atelier studio button `{studio_button}` should be enabled"
        );
    }

    // Sanity-check that the collected AccessibilityNode `selected` flag agrees with `Screen::selected`.
    for pen in &labels {
        let node = buttons
            .iter()
            .find(|b| b.label.as_deref() == Some(pen.as_str()))
            .unwrap_or_else(|| panic!("pen `{pen}` missing from collected toolbar buttons"));
        assert_eq!(
            node.selected,
            label_selected(app, pen),
            "accessibility tree `selected` disagreed with `Screen::selected` for `{pen}`"
        );
    }

    labels
}

/// Arms `annotate.measure` on the page canvas (opening the Measure dialog and pressing
/// `"Measure on Page"` so the dialog closes while measurement stays armed on the toolbar).
fn arm_measure_on_page(app: &mut Headless) {
    press_tool(app, "annotate.measure");
    app.wait_for("role:dialog")
        .expect("Measure dialog opens on 1st click");
    app.press("role:dialog >> label:Measure on Page")
        .expect("click Measure on Page to arm canvas measurement");
    app.wait_for_gone("role:dialog", DIALOG_WAIT)
        .expect("Measure dialog closes after Measure on Page");
    app.settle();
    assert_tool_pressed(app, "annotate.measure", true, "after Measure on Page");
}

fn assert_only_annotate_pointer_active(app: &Headless, active: Option<&str>, context: &str) {
    for &id in ANNOTATE_POINTER_TOOLS {
        assert_tool_pressed(app, id, active == Some(id), context);
    }
    assert_tool_pressed(
        app,
        "annotate.measure",
        active == Some("annotate.measure"),
        context,
    );
}

fn active_favorite_pen_index(app: &Headless, fav_pens: &[String]) -> Option<usize> {
    let active: Vec<usize> = fav_pens
        .iter()
        .enumerate()
        .filter_map(|(idx, pen)| label_selected(app, pen).then_some(idx))
        .collect();
    assert!(
        active.len() <= 1,
        "at most one favourite pen may be selected at once, got indices {active:?}"
    );
    active.into_iter().next()
}

fn assert_only_write_pointer_active(
    app: &Headless,
    fav_pens: &[String],
    active_pen: Option<usize>,
    active_studio_tool: Option<&str>,
    active_tool: Option<&str>,
    context: &str,
) {
    for (idx, pen) in fav_pens.iter().enumerate() {
        assert_label_selected(app, pen, active_pen == Some(idx), context);
    }
    for &id in WRITE_POINTER_TOOLS {
        assert_tool_pressed(app, id, active_tool == Some(id), context);
    }
    let eraser_active = matches!(
        active_tool,
        Some("ink.eraser_stroke" | "ink.eraser_area" | "ink.eraser_highlighter")
    );
    assert_label_pressed(app, "Eraser", eraser_active, context);
    assert_label_selected(
        app,
        "Laser pointer",
        active_studio_tool == Some("Laser pointer"),
        context,
    );
    let any_pointer_active =
        active_pen.is_some() || active_studio_tool.is_some() || active_tool.is_some();
    assert_label_pressed(app, "Panning hand", !any_pointer_active, context);
}

#[test]
fn read_toolbar_every_icon_toggles_and_unselects() {
    let _guard = test_guard();
    let mut app = open_sample_doc();

    // Exhaustive inventory: every single Read toolbar icon (toggles + non-toggles) plus `All Tools`.
    assert_toolbar_inventory(&app, "Read", READ_TOOLBAR_IDS, READ_TOGGLE_IDS, 1);

    // 1. Continuous scroll starts ON (true): 1st click -> OFF, 2nd click -> ON.
    assert_tool_pressed(
        &app,
        "view.toggle_continuous",
        true,
        "Read continuous initial",
    );
    press_tool(&mut app, "view.toggle_continuous");
    assert_tool_pressed(
        &app,
        "view.toggle_continuous",
        false,
        "Read continuous 1st click",
    );
    press_tool(&mut app, "view.toggle_continuous");
    assert_tool_pressed(
        &app,
        "view.toggle_continuous",
        true,
        "Read continuous 2nd click",
    );

    // 2. Find in document: 1st click opens Find bar & presses toggle; 2nd click closes & unselects.
    assert_tool_pressed(&app, "find.open", false, "Read find initial");
    press_tool(&mut app, "find.open");
    app.wait_for("text:Find in document")
        .expect("Find bar opens");
    assert_tool_pressed(&app, "find.open", true, "Read find 1st click");
    press_tool(&mut app, "find.open");
    app.wait_for_gone("text:Find in document", DIALOG_WAIT)
        .expect("Find bar closes on 2nd click");
    assert_tool_pressed(&app, "find.open", false, "Read find 2nd click");

    // 3. Reflow mode: 1st click opens Reflow modal & presses toggle; Escape closes & unselects.
    assert_tool_pressed(&app, "view.reflow_mode", false, "Read reflow initial");
    press_tool(&mut app, "view.reflow_mode");
    app.wait_for("role:dialog")
        .expect("Reflow dialog opens on 1st click");
    assert_tool_pressed(&app, "view.reflow_mode", true, "Read reflow 1st click");
    app.press_key("escape").expect("Escape closes Reflow");
    app.wait_for_gone("role:dialog", DIALOG_WAIT)
        .expect("Reflow dialog closes");
    app.settle();
    assert_tool_pressed(&app, "view.reflow_mode", false, "Read reflow after Escape");

    // 4. Bionic reading: 1st click enables Bionic (opens Reflow preview; closing preview keeps
    //    Bionic pressed); 2nd click cleanly turns Bionic OFF without reopening a modal.
    assert_tool_pressed(&app, "view.bionic_reading", false, "Read bionic initial");
    press_tool(&mut app, "view.bionic_reading");
    app.wait_for("role:dialog")
        .expect("Bionic reading opens Reflow preview");
    app.press_key("escape")
        .expect("Escape closes Reflow preview");
    app.wait_for_gone("role:dialog", DIALOG_WAIT)
        .expect("Reflow preview closes");
    app.settle();
    assert_tool_pressed(&app, "view.bionic_reading", true, "Read bionic 1st click");
    press_tool(&mut app, "view.bionic_reading");
    assert!(
        !app.screen()
            .matches("role:dialog")
            .expect("valid dialog selector"),
        "turning Bionic reading off should not open a modal"
    );
    assert_tool_pressed(&app, "view.bionic_reading", false, "Read bionic 2nd click");

    // 5. Reading theme bar: 1st click opens theme bar & presses toggle; 2nd click closes & unselects.
    assert_tool_pressed(
        &app,
        "view.reading_theme",
        false,
        "Read reading_theme initial",
    );
    press_tool(&mut app, "view.reading_theme");
    assert_tool_pressed(
        &app,
        "view.reading_theme",
        true,
        "Read reading_theme 1st click",
    );
    press_tool(&mut app, "view.reading_theme");
    assert_tool_pressed(
        &app,
        "view.reading_theme",
        false,
        "Read reading_theme 2nd click",
    );

    // 6. Snapshot pointer tool: 1st click selects, 2nd click unselects cleanly.
    assert_tool_pressed(&app, "tools.snapshot", false, "Read snapshot initial");
    press_tool(&mut app, "tools.snapshot");
    assert_tool_pressed(&app, "tools.snapshot", true, "Read snapshot 1st click");
    press_tool(&mut app, "tools.snapshot");
    assert_tool_pressed(&app, "tools.snapshot", false, "Read snapshot 2nd click");

    // 7. CAD view: 1st click turns ON cleanly (no modal); 2nd click turns OFF cleanly.
    assert_tool_pressed(&app, "view.cad_mode", false, "Read cad_mode initial");
    press_tool(&mut app, "view.cad_mode");
    assert!(
        !app.screen()
            .matches("role:dialog")
            .expect("valid dialog selector"),
        "toggling CAD mode should not open a modal"
    );
    assert_tool_pressed(&app, "view.cad_mode", true, "Read cad_mode 1st click");
    press_tool(&mut app, "view.cad_mode");
    assert_tool_pressed(&app, "view.cad_mode", false, "Read cad_mode 2nd click");

    // Exercise one-shot Read action buttons to verify they activate cleanly without sticking pressed.
    for id in [
        "view.zoom_in",
        "view.zoom_out",
        "view.fit_width",
        "view.fit_page",
        "view.layout_single",
        "view.layout_facing",
    ] {
        press_tool(&mut app, id);
        assert_eq!(
            tool_pressed(&app, id),
            None,
            "one-shot Read button `{id}` must stay non-toggle"
        );
    }
}

#[test]
fn annotate_toolbar_every_tool_toggles_off_and_mutually_excludes() {
    let _guard = test_guard();
    let mut app = open_sample_doc();
    switch_mode(&mut app, "Annotate", "markup.highlight");

    // Exhaustive inventory: all 47 Annotate toolbar icons (25 toggles + 22 non-toggles) plus `All Tools`.
    assert_toolbar_inventory(
        &app,
        "Annotate",
        ANNOTATE_TOOLBAR_IDS,
        ANNOTATE_TOGGLE_IDS,
        1,
    );

    // 1. Every single Annotate pointer tool turns pressed on 1st click and unselects on 2nd click.
    assert_only_annotate_pointer_active(&app, None, "Annotate initial state");
    for &id in ANNOTATE_POINTER_TOOLS {
        press_tool(&mut app, id);
        assert_only_annotate_pointer_active(&app, Some(id), &format!("1st click `{id}`"));

        press_tool(&mut app, id);
        assert_only_annotate_pointer_active(&app, None, &format!("2nd click `{id}`"));
    }

    // 2. Full mutual-exclusion chain across ALL 22 direct Annotate pointer tools:
    //    Sticky Markup (7) -> BlockSelect (1) -> Click-to-place (5) -> Shapes (9) -> Sticky Markup.
    for &id in ANNOTATE_POINTER_TOOLS {
        press_tool(&mut app, id);
        assert_only_annotate_pointer_active(&app, Some(id), &format!("switch directly to `{id}`"));
    }
    // Cross-family jump back from last Shape (`annotate.star`) to Sticky Markup (`markup.highlight`).
    press_tool(&mut app, "markup.highlight");
    assert_only_annotate_pointer_active(&app, Some("markup.highlight"), "star -> highlight");
    // Unselect highlight on 2nd click.
    press_tool(&mut app, "markup.highlight");
    assert_only_annotate_pointer_active(&app, None, "unselect highlight");

    // 3. MeasureTool: 1st click opens dialog & clears active pointer tool; Measure on Page keeps
    //    it pressed; 2nd click unselects it; selecting another Annotate tool also unselects it.
    press_tool(&mut app, "annotate.rectangle");
    assert_only_annotate_pointer_active(&app, Some("annotate.rectangle"), "before measure");
    arm_measure_on_page(&mut app);
    assert_only_annotate_pointer_active(
        &app,
        Some("annotate.measure"),
        "measure unselects rectangle",
    );
    // 2nd click on MeasureTool unselects cleanly.
    press_tool(&mut app, "annotate.measure");
    assert_only_annotate_pointer_active(&app, None, "measure 2nd click unselects");

    // Re-arm MeasureTool, then select a Sticky Markup tool -> MeasureTool must unselect cleanly.
    arm_measure_on_page(&mut app);
    press_tool(&mut app, "markup.underline");
    assert_only_annotate_pointer_active(
        &app,
        Some("markup.underline"),
        "underline unselects measure",
    );
    press_tool(&mut app, "markup.underline");
    assert_only_annotate_pointer_active(&app, None, "underline 2nd click");

    // 4. Panel & overlay toggles on Annotate: Margin Notes and Annotation List.
    assert_tool_pressed(&app, "annotate.margin_notes", false, "margin_notes initial");
    press_tool(&mut app, "annotate.margin_notes");
    assert_tool_pressed(
        &app,
        "annotate.margin_notes",
        true,
        "margin_notes 1st click",
    );
    press_tool(&mut app, "annotate.margin_notes");
    assert_tool_pressed(
        &app,
        "annotate.margin_notes",
        false,
        "margin_notes 2nd click",
    );

    assert_tool_pressed(&app, "annotate.list", false, "annotate.list initial");
    press_tool(&mut app, "annotate.list");
    assert_tool_pressed(&app, "annotate.list", true, "annotate.list 1st click");
    press_tool(&mut app, "annotate.list");
    assert_tool_pressed(&app, "annotate.list", false, "annotate.list 2nd click");

    // Restore Read mode so subsequent tests start cleanly.
    switch_mode(&mut app, "Read", "view.zoom_in");
}

#[test]
fn write_toolbar_every_tool_including_pens_and_erasers_toggles_off_and_mutually_excludes() {
    let _guard = test_guard();
    let mut app = open_sample_doc();
    switch_mode(&mut app, "Write", "ink.eraser_stroke");

    // Exhaustive inventory: All Tools + Atelier Studio rack (23 buttons) + all 41 Write commands.
    assert_toolbar_inventory(
        &app,
        "Write",
        WRITE_TOOLBAR_IDS,
        WRITE_TOGGLE_IDS,
        WRITE_EXTRA_NON_TESTID_BUTTONS,
    );
    let fav_pens = discover_favorite_pen_labels(&app);

    // Entering Write mode from Read arms the chosen favourite pen (no other Write pointer tool active).
    let initial_pen = active_favorite_pen_index(&app, &fav_pens)
        .expect("entering Write mode from Read should arm the chosen favourite pen");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        Some(initial_pen),
        None,
        None,
        "entering Write mode",
    );

    // Pressing `Panning hand` cleanly disarms the active pen (zero pointer tools active).
    press_label(&mut app, "Panning hand");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        None,
        "disarm initial favourite pen via Panning hand",
    );

    // 1. Every single default Favourite Pen (all 7, including Cosmic Nebula) arms cleanly on 1st
    //    click, opens its inline Customize Pen popover on 2nd click while staying selected (closed
    //    by Escape), and disarms cleanly via `Panning hand`.
    for (idx, pen) in fav_pens.iter().enumerate() {
        press_label(&mut app, pen);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            Some(idx),
            None,
            None,
            &format!("1st click favourite pen {idx} (`{pen}`)"),
        );

        if idx == 0 || idx == 3 {
            press_label(&mut app, pen);
            app.wait_for("label:Reset pen rack").unwrap_or_else(|e| {
                panic!("2nd click on active pen {idx} opens Customize popover: {e}")
            });
            assert_only_write_pointer_active(
                &app,
                &fav_pens,
                Some(idx),
                None,
                None,
                &format!("Customize popover open keeps pen {idx} selected"),
            );
            app.press_key("escape")
                .unwrap_or_else(|e| panic!("Escape closes Customize popover for pen {idx}: {e}"));
            app.wait_for_gone("label:Reset pen rack", DIALOG_WAIT)
                .unwrap_or_else(|e| panic!("Customize popover closes for pen {idx}: {e}"));
            app.settle();
            assert_only_write_pointer_active(
                &app,
                &fav_pens,
                Some(idx),
                None,
                None,
                &format!("closing Customize popover keeps pen {idx} selected"),
            );
        }

        press_label(&mut app, "Panning hand");
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            None,
            &format!("Panning hand disarms favourite pen {idx} (`{pen}`)"),
        );
    }

    // 2. Atelier Studio Eraser and Optical Laser pointer toggles select and cleanly toggle off.
    press_label(&mut app, "Eraser");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        Some("ink.eraser_stroke"),
        "1st click studio Eraser",
    );
    press_label(&mut app, "Eraser");
    assert_only_write_pointer_active(&app, &fav_pens, None, None, None, "2nd click studio Eraser");

    press_label(&mut app, "Laser pointer");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        Some("Laser pointer"),
        None,
        "1st click studio Laser pointer",
    );
    // 2nd click on the active Laser pointer slot opens its options popover (matching pen slots),
    // where "Turn off" deactivates the laser cleanly.
    press_label(&mut app, "Laser pointer");
    app.wait_for("label:Turn off")
        .expect("2nd click on active Laser pointer opens options popover");
    press_label(&mut app, "Turn off");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        None,
        "Turn off inside Laser pointer popover",
    );

    // 3. Every Write pointer tool (3 Erasers, Lasso, Tape, Eyedropper) selects on 1st click and
    //    cleanly unselects on 2nd click WITHOUT silently re-arming any Favourite Pen.
    for &id in WRITE_POINTER_TOOLS {
        press_tool(&mut app, id);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            Some(id),
            &format!("1st click Write tool `{id}`"),
        );

        press_tool(&mut app, id);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            None,
            &format!("2nd click Write tool `{id}` (must not re-arm pen)"),
        );
    }

    // 4. Full mutual-exclusion chain across ALL 7 Favourite Pens, Laser pointer, and ALL 6 Write
    //    pointer tools:
    //    Pen 0 .. Pen 6 -> Laser pointer -> Eraser Stroke -> Eraser Area -> Eraser Highlighter
    //    -> Lasso -> Tape -> Eyedropper -> Pen 0.
    for (idx, pen) in fav_pens.iter().enumerate() {
        press_label(&mut app, pen);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            Some(idx),
            None,
            None,
            &format!("chain select favourite pen {idx}"),
        );
    }
    press_label(&mut app, "Laser pointer");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        Some("Laser pointer"),
        None,
        "chain select Laser pointer after pen 6",
    );
    for &id in WRITE_POINTER_TOOLS {
        press_tool(&mut app, id);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            Some(id),
            &format!("chain select Write tool `{id}`"),
        );
    }
    // Switching back from Eyedropper to Pen 0 unselects Eyedropper cleanly.
    press_label(&mut app, &fav_pens[0]);
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        Some(0),
        None,
        None,
        "eyedropper -> favourite pen 0",
    );
    // Disarm Pen 0 via Panning hand so zero pointer tools remain active.
    press_label(&mut app, "Panning hand");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        None,
        "disarm pen 0 via Panning hand after chain",
    );

    // 5. Drawing Guides (Ruler, Protractor, Compass): each toggles on/off, mutually excludes
    //    the other guides, and keeps the Atelier studio `Ruler` toggle synchronized.
    for &guide in WRITE_GUIDE_TOOLS {
        assert_tool_pressed(&app, guide, false, &format!("guide `{guide}` initial"));
        press_tool(&mut app, guide);
        for &other in WRITE_GUIDE_TOOLS {
            assert_tool_pressed(
                &app,
                other,
                other == guide,
                &format!("1st click guide `{guide}`"),
            );
        }
        assert_label_pressed(
            &app,
            "Ruler",
            guide == "ink.ruler",
            &format!("studio Ruler synced with `{guide}`"),
        );
        press_tool(&mut app, guide);
        assert_tool_pressed(&app, guide, false, &format!("2nd click guide `{guide}`"));
        assert_label_pressed(&app, "Ruler", false, "studio Ruler off after 2nd click");
    }
    // Mutual exclusion chain across all 3 guides without clicking off in between.
    for &guide in WRITE_GUIDE_TOOLS {
        press_tool(&mut app, guide);
        for &other in WRITE_GUIDE_TOOLS {
            assert_tool_pressed(
                &app,
                other,
                other == guide,
                &format!("chain guide `{guide}`"),
            );
        }
        assert_label_pressed(
            &app,
            "Ruler",
            guide == "ink.ruler",
            &format!("studio Ruler synced in chain `{guide}`"),
        );
    }
    press_tool(&mut app, "ink.compass");
    for &guide in WRITE_GUIDE_TOOLS {
        assert_tool_pressed(&app, guide, false, "all guides off after 2nd click");
    }
    assert_label_pressed(&app, "Ruler", false, "studio Ruler off after compass off");

    // 6. Orthogonal studio & overlay toggles: Automatic shapes and Zoom writing pad.
    let initial_auto = label_pressed(&app, "Automatic shapes") == Some(Checked::True);
    press_label(&mut app, "Automatic shapes");
    assert_label_pressed(
        &app,
        "Automatic shapes",
        !initial_auto,
        "Automatic shapes 1st click",
    );
    press_label(&mut app, "Automatic shapes");
    assert_label_pressed(
        &app,
        "Automatic shapes",
        initial_auto,
        "Automatic shapes 2nd click restores default",
    );

    assert_tool_pressed(&app, "ink.zoom_pad", false, "zoom_pad initial");
    press_tool(&mut app, "ink.zoom_pad");
    assert_tool_pressed(&app, "ink.zoom_pad", true, "zoom_pad 1st click");
    press_tool(&mut app, "ink.zoom_pad");
    assert_tool_pressed(&app, "ink.zoom_pad", false, "zoom_pad 2nd click");

    // Restore Read mode so subsequent tests start cleanly.
    switch_mode(&mut app, "Read", "view.zoom_in");
}

#[test]
fn escape_and_mode_switch_clear_active_pointer_tools() {
    let _guard = test_guard();
    let mut app = open_sample_doc();

    // --- PART A: Escape (`LeaveModes`) clears active pointer tools in Read, Annotate, and Write ---

    // Read: Snapshot clears on Escape.
    press_tool(&mut app, "tools.snapshot");
    assert_tool_pressed(&app, "tools.snapshot", true, "Read snapshot before Escape");
    app.press_key("escape").expect("Escape clears Snapshot");
    app.settle();
    assert_tool_pressed(&app, "tools.snapshot", false, "Read snapshot after Escape");

    // Annotate: Sticky Markup, BlockSelect, Click-to-place, Shapes, and Measure all clear on Escape.
    switch_mode(&mut app, "Annotate", "markup.highlight");
    for id in [
        "markup.highlight",
        "annotate.note",
        "annotate.block_select",
        "annotate.sticky",
        "annotate.stamp",
        "annotate.rectangle",
        "annotate.star",
    ] {
        press_tool(&mut app, id);
        assert_only_annotate_pointer_active(&app, Some(id), &format!("`{id}` before Escape"));
        app.press_key("escape")
            .unwrap_or_else(|e| panic!("Escape after `{id}`: {e}"));
        app.settle();
        assert_only_annotate_pointer_active(&app, None, &format!("`{id}` after Escape"));
    }
    // Measure armed on page clears on Escape too.
    arm_measure_on_page(&mut app);
    app.press_key("escape")
        .expect("Escape clears Measure on page");
    app.settle();
    assert_only_annotate_pointer_active(&app, None, "Measure after Escape");

    // Write: Favourite Pens, Laser pointer, Erasers, Lasso, Tape, and Eyedropper clear on Escape.
    switch_mode(&mut app, "Write", "ink.eraser_stroke");
    let fav_pens = discover_favorite_pen_labels(&app);
    // Initial armed pen clears on Escape.
    let initial_pen = active_favorite_pen_index(&app, &fav_pens)
        .expect("entering Write mode arms the chosen favourite pen");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        Some(initial_pen),
        None,
        None,
        "Write initial pen before Escape",
    );
    app.press_key("escape").expect("Escape clears armed pen");
    app.settle();
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        None,
        "Write initial pen after Escape",
    );

    // Cosmic Nebula effect pen (index 3) and Pencil (index 6) clear cleanly on Escape.
    for pen_idx in [3, 6] {
        press_label(&mut app, &fav_pens[pen_idx]);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            Some(pen_idx),
            None,
            None,
            &format!("Write pen {pen_idx} before Escape"),
        );
        app.press_key("escape")
            .unwrap_or_else(|e| panic!("Escape clears armed pen {pen_idx}: {e}"));
        app.settle();
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            None,
            &format!("Write pen {pen_idx} after Escape"),
        );
    }

    // Studio Optical Laser pointer clears on Escape.
    press_label(&mut app, "Laser pointer");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        Some("Laser pointer"),
        None,
        "Write Laser pointer before Escape",
    );
    app.press_key("escape")
        .expect("Escape clears Write Laser pointer");
    app.settle();
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        None,
        None,
        "Write Laser pointer after Escape",
    );

    // Every Write pointer tool clears on Escape with zero pen re-arm leak.
    for &id in WRITE_POINTER_TOOLS {
        press_tool(&mut app, id);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            Some(id),
            &format!("`{id}` before Escape"),
        );
        app.press_key("escape")
            .unwrap_or_else(|e| panic!("Escape after Write `{id}`: {e}"));
        app.settle();
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            None,
            &format!("`{id}` after Escape"),
        );
    }

    // --- PART B: Mode switching clears active pointer tools with zero leaks ---

    // Read Snapshot -> switch to Annotate -> back to Read => Snapshot is OFF.
    switch_mode(&mut app, "Read", "view.zoom_in");
    press_tool(&mut app, "tools.snapshot");
    assert_tool_pressed(&app, "tools.snapshot", true, "Snapshot before mode switch");
    switch_mode(&mut app, "Annotate", "markup.highlight");
    switch_mode(&mut app, "Read", "view.zoom_in");
    assert_tool_pressed(&app, "tools.snapshot", false, "Snapshot after mode switch");

    // Annotate tools (Sticky Markup, BlockSelect, Click-to-place, Shape, Measure) -> switch to
    // Read -> back to Annotate => zero active pointer tools.
    switch_mode(&mut app, "Annotate", "markup.highlight");
    for id in [
        "markup.highlight",
        "annotate.block_select",
        "annotate.sticky",
        "annotate.rectangle",
    ] {
        press_tool(&mut app, id);
        assert_only_annotate_pointer_active(&app, Some(id), &format!("`{id}` before mode switch"));
        switch_mode(&mut app, "Read", "view.zoom_in");
        switch_mode(&mut app, "Annotate", "markup.highlight");
        assert_only_annotate_pointer_active(
            &app,
            None,
            &format!("`{id}` leaked across mode switch"),
        );
    }
    arm_measure_on_page(&mut app);
    switch_mode(&mut app, "Read", "view.zoom_in");
    switch_mode(&mut app, "Annotate", "markup.highlight");
    assert_only_annotate_pointer_active(&app, None, "Measure leaked across mode switch");

    // Keyboard mode cycling (`Ctrl+Shift+M` / `StepMode`) also clears active Annotate pointer tools.
    press_tool(&mut app, "markup.underline");
    assert_only_annotate_pointer_active(
        &app,
        Some("markup.underline"),
        "underline before Ctrl+Shift+M",
    );
    app.press_key("mod+shift+m")
        .expect("Ctrl+Shift+M steps Annotate -> Write");
    app.wait_for("id:ink.eraser_stroke")
        .expect("Write toolbar shows after Ctrl+Shift+M");
    app.settle();
    switch_mode(&mut app, "Annotate", "markup.highlight");
    assert_only_annotate_pointer_active(&app, None, "underline leaked across Ctrl+Shift+M");

    // Write pointer tools (Laser pointer, Erasers, Lasso, Tape, Eyedropper) -> switch to Read
    // -> back to Write => previous Write pointer tool is OFF (zero leak).
    switch_mode(&mut app, "Write", "ink.eraser_stroke");
    press_label(&mut app, "Laser pointer");
    assert_only_write_pointer_active(
        &app,
        &fav_pens,
        None,
        Some("Laser pointer"),
        None,
        "Write Laser pointer before mode switch",
    );
    switch_mode(&mut app, "Read", "view.zoom_in");
    switch_mode(&mut app, "Write", "ink.eraser_stroke");
    assert_label_selected(
        &app,
        "Laser pointer",
        false,
        "Write Laser pointer leaked across mode switch",
    );

    for &id in &[
        "ink.eraser_stroke",
        "ink.lasso",
        "ink.tape",
        "ink.eyedropper",
    ] {
        press_tool(&mut app, id);
        assert_only_write_pointer_active(
            &app,
            &fav_pens,
            None,
            None,
            Some(id),
            &format!("Write `{id}` before mode switch"),
        );
        switch_mode(&mut app, "Read", "view.zoom_in");
        // Verify Snapshot is still off in Read, then return to Write.
        assert_tool_pressed(
            &app,
            "tools.snapshot",
            false,
            &format!("Read snapshot clean after Write `{id}`"),
        );
        switch_mode(&mut app, "Write", "ink.eraser_stroke");
        assert_tool_pressed(
            &app,
            id,
            false,
            &format!("Write `{id}` leaked across mode switch"),
        );
    }

    // Restore default chosen pen (index 0) and Read mode so process-global settings remain clean.
    if active_favorite_pen_index(&app, &fav_pens) != Some(0) {
        press_label(&mut app, &fav_pens[0]);
    }
    press_label(&mut app, "Panning hand");
    switch_mode(&mut app, "Read", "view.zoom_in");
}
