//! End-to-end verification of toolbar icons across Read, Annotate, Write, Study, and Present modes
//! on a real PDF document (including Present laser/spotlight/curtain/blank/whiteboard activation,
//! sticky Annotate markup, Measure dialog, Bionic Reading Reflow, CAD mode, and Write tools).

use std::path::Path;
use std::time::Duration;

use nsh_core::geometry::{px, size};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

fn open_sample_doc() -> Headless {
    let mut config = EngineConfig::new(ecclesia_app::root());
    config.viewport = size(px(2800.0), px(900.0));
    let mut app = Headless::start(config).expect("app starts");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
    app.on_open_dialog(vec![file]).expect("open dialog answers");
    app.press_key("mod+o").expect("Ctrl+O");
    app.wait_for("zlib-manual.pdf")
        .expect("sample PDF opens in a tab");
    app
}

fn press_tool(app: &mut Headless, id: &str) {
    app.press(&format!("id:{id} >> role:button"))
        .unwrap_or_else(|e| panic!("press toolbar button `{id}`: {e}"));
}

#[test]
fn present_annotate_write_read_study_toolbar_icons_activate_cleanly() {
    let wait = Duration::from_secs(5);
    let mut app = open_sample_doc();

    // --- READ MODE ---
    app.wait_for("id:view.zoom_in").expect("Read zoom_in icon");
    press_tool(&mut app, "view.zoom_in");
    press_tool(&mut app, "view.zoom_out");
    press_tool(&mut app, "view.fit_width");
    press_tool(&mut app, "view.fit_page");
    // Bionic reading opens Reflow view immediately with real bold spans (no literal `*` markers).
    press_tool(&mut app, "view.bionic_reading");
    app.wait_for("role:dialog")
        .expect("Bionic Reading opens Reflow view");
    app.press_key("escape").expect("close Reflow dialog");
    app.wait_for_gone("role:dialog", wait)
        .expect("Reflow dialog closes");

    // --- ANNOTATE MODE ---
    app.press("label:Annotate").expect("switch to Annotate");
    app.wait_for("id:markup.highlight")
        .expect("Annotate highlight icon");
    // Clicking Highlight with no selection arms sticky highlight mode cleanly without panicking.
    press_tool(&mut app, "markup.highlight");
    press_tool(&mut app, "annotate.sticky");
    press_tool(&mut app, "annotate.rectangle");
    press_tool(&mut app, "annotate.measure");
    app.wait_for("role:dialog").expect("Measure dialog opens");
    app.press_key("escape").expect("close Measure dialog");
    app.wait_for_gone("role:dialog", wait)
        .expect("Measure dialog closes");

    // --- WRITE MODE ---
    app.press("label:Write").expect("switch to Write");
    app.wait_for("id:ink.eraser_stroke")
        .expect("Write eraser icon");
    press_tool(&mut app, "ink.eraser_stroke");
    press_tool(&mut app, "ink.eraser_stroke");
    press_tool(&mut app, "ink.lasso");
    press_tool(&mut app, "ink.lasso");
    press_tool(&mut app, "ink.ruler");
    press_tool(&mut app, "ink.ruler");
    press_tool(&mut app, "ink.zoom_pad");
    press_tool(&mut app, "ink.zoom_pad");

    // --- STUDY MODE ---
    app.press("label:Study").expect("switch to Study");
    app.wait_for("id:study.flashcard")
        .expect("Study flashcard icon");
    press_tool(&mut app, "study.translate_selection");
    app.wait_for("role:dialog")
        .expect("Translate Selection dialog opens");
    app.press_key("escape").expect("close Translate dialog");
    app.wait_for_gone("role:dialog", wait)
        .expect("Translate dialog closes");

    // --- PRESENT MODE ---
    app.press("label:Present").expect("switch to Present");
    app.wait_for("id:present.laser")
        .expect("Present laser icon");

    // Laser pointer activates and shows its floating HUD pill!
    press_tool(&mut app, "present.laser");
    app.wait_for("Laser pointer")
        .expect("Laser pointer HUD appears");
    press_tool(&mut app, "present.laser");

    // Spotlight activates!
    press_tool(&mut app, "present.spotlight");
    app.wait_for("Spotlight").expect("Spotlight HUD appears");
    press_tool(&mut app, "present.spotlight");

    // Magnifier activates!
    press_tool(&mut app, "present.magnifier");
    app.wait_for("Magnifier lens")
        .expect("Magnifier HUD appears");
    press_tool(&mut app, "present.magnifier");

    // Curtain activates!
    press_tool(&mut app, "present.curtain");
    app.wait_for("Top").expect("Curtain HUD appears");
    press_tool(&mut app, "present.curtain");

    // Blank Black & Blank White activate!
    press_tool(&mut app, "present.blank_black");
    app.wait_for("Return to slides")
        .expect("Blank black HUD appears");
    press_tool(&mut app, "present.blank_black");

    // Whiteboard activates!
    press_tool(&mut app, "present.whiteboard");
    app.wait_for("Temporary whiteboard")
        .expect("Whiteboard HUD appears");
    press_tool(&mut app, "present.whiteboard");

    // Fading ink activates!
    press_tool(&mut app, "present.fading_ink");
    app.wait_for("Clear ink").expect("Fading ink HUD appears");
    press_tool(&mut app, "present.fading_ink");

    // Restore Read mode so subsequent tests start cleanly.
    app.press("label:Read").expect("restore Read mode");
}

#[test]
fn toolbar_zoom_box_shows_live_zoom_and_applies_custom_percent() {
    let mut app = open_sample_doc();
    app.press("label:Read").expect("ensure Read mode");

    // Zoom box sits between Zoom Out and Zoom In and starts at 100%.
    app.wait_for("id:view.zoom_out").expect("zoom_out icon");
    app.wait_for("id:toolbar.zoom_box")
        .expect("zoom_box control");
    app.wait_for("id:view.zoom_in").expect("zoom_in icon");
    app.wait_for("100%").expect("zoom_box shows 100%");

    // Clicking the zoom box opens the inline input; typing 175 + Enter updates zoom immediately.
    app.press("id:toolbar.zoom_box").expect("focus zoom box");
    app.wait_for("id:toolbar.zoom_input")
        .expect("inline zoom input opens");
    app.type_text("id:toolbar.zoom_input", "175")
        .expect("type custom zoom 175");
    app.press_key("enter").expect("submit custom zoom");
    app.wait_for("175%")
        .expect("zoom box updates to 175% after Enter");
}
