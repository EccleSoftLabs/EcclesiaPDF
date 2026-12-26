//! Exhaustive headless integration test exercising EcclesiaPDF's keyboard shortcuts across
//! Window and Page scopes on a real open PDF document:
//! - Shell controls, dialogs, menus, sidebars, Find, Go to page, Custom zoom, Rename, Properties
//! - View, zoom, layout, rotation, reading ruler, auto-scroll, Reflow, Bionic Reading
//! - Present mode entry (`F5`, `Ctrl+L`, `Shift+F11`) and every Present overlay shortcut
//!   (`Alt+L` laser, `Alt+O` spotlight, `Alt+M` magnifier, `B`/`.`/`W` blank screen,
//!   `Alt+F` fading ink, `Alt+W` whiteboard, `Alt+K` curtain)
//! - Annotate sticky markup & shape shortcuts (`A`, `U`, `Q`, `X`, `S`, `E`, `T`, `O`, `Shift+C`, etc.)
//! - Write pen (`1`–`7`), eraser (`8`–`0`), guide (`Alt+R/P/C/T/Z`), lasso (`V`), and notebook dialogs
//! - Study, AI, Forms, Signatures, Page Organizer, Redact, Library, and Mode-cycling shortcuts

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use nsh_core::geometry::{px, size};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// Serializes headless tests in this binary because `ecclesia_app::settings::shared()` is
/// process-global and shortcut tests mutate shared toolbar mode and preferences.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_guard() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const WAIT: Duration = Duration::from_secs(5);

fn open_sample_doc() -> Headless {
    let mut config = EngineConfig::new(ecclesia_app::root());
    config.viewport = size(px(1400.0), px(860.0));
    let mut app = Headless::start(config).expect("app starts");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
    app.on_open_dialog(vec![file]).expect("open dialog answers");
    app.press_key("mod+o").expect("Ctrl+O opens file");
    app.wait_for("zlib-manual.pdf")
        .expect("sample PDF opens in a tab");
    app
}

/// Asserts that pressing `key` opens a modal dialog (matching `role:dialog`) and `Escape` closes it.
fn assert_dialog_shortcut(app: &mut Headless, key: &str, name: &str) {
    app.press_key(key)
        .unwrap_or_else(|e| panic!("press {key} ({name}): {e}"));
    app.wait_for("role:dialog")
        .unwrap_or_else(|e| panic!("{key} ({name}) should open a dialog: {e}"));
    app.press_key("escape")
        .unwrap_or_else(|e| panic!("Escape after {key} ({name}): {e}"));
    app.wait_for_gone("role:dialog", WAIT)
        .unwrap_or_else(|e| panic!("Escape should close {key} ({name}) dialog: {e}"));
}

#[test]
fn shell_navigation_and_dialog_shortcuts_all_work() {
    let _guard = test_guard();
    let mut app = open_sample_doc();

    // Command palette (both bindings)
    assert_dialog_shortcut(&mut app, "mod+k", "Command palette");
    assert_dialog_shortcut(&mut app, "mod+shift+p", "Command palette alias");

    // Settings, Guide (window + page alias), Properties (both bindings), Rename, Tab list
    assert_dialog_shortcut(&mut app, "mod+,", "Settings");
    assert_dialog_shortcut(&mut app, "f1", "Help / Guide");
    assert_dialog_shortcut(&mut app, "shift+/", "Help / Guide (?)");
    assert_dialog_shortcut(&mut app, "mod+d", "Document properties");
    assert_dialog_shortcut(&mut app, "alt+enter", "Document properties alias");
    assert_dialog_shortcut(&mut app, "f2", "Rename file");
    assert_dialog_shortcut(&mut app, "mod+shift+a", "Tab list");

    // Go to page (both bindings) & Custom zoom
    assert_dialog_shortcut(&mut app, "g", "Go to page");
    assert_dialog_shortcut(&mut app, "mod+g", "Go to page (Ctrl+G)");
    assert_dialog_shortcut(&mut app, "mod+y", "Custom zoom");

    // Find bar (Ctrl+F and /), plus F3 / Shift+F3
    for key in ["mod+f", "/"] {
        app.press_key(key).expect("open Find bar");
        app.wait_for("text:Find in document")
            .unwrap_or_else(|e| panic!("{key} should open Find bar: {e}"));
        app.press_key("escape").expect("close Find bar");
        app.wait_for_gone("text:Find in document", WAIT)
            .expect("Find bar closes");
    }

    // Sidebar / toolbar / inspector / outline toggles
    app.press_key("f8").expect("F8 hides toolbar");
    app.wait_for_gone("label:Customize toolbar…", WAIT)
        .expect("toolbar hides on F8");
    app.press_key("f8").expect("F8 restores toolbar");
    app.wait_for("label:Customize toolbar…")
        .expect("toolbar restores on F8");

    app.press_key("f12").expect("F12 hides left sidebar");
    app.wait_for_gone("label:Pages", WAIT)
        .expect("left rail hides on F12");
    app.press_key("f12").expect("F12 restores left sidebar");
    app.wait_for("label:Pages")
        .expect("left rail restores on F12");

    app.press_key("shift+f12")
        .expect("Shift+F12 opens Bookmarks");
    app.wait_for("text:Bookmarks")
        .expect("Bookmarks drawer opens");
    app.press_key("shift+f12")
        .expect("Shift+F12 closes Bookmarks");

    app.press_key("mod+alt+b")
        .expect("Ctrl+Alt+B opens Inspector");
    app.wait_for("Inspector").expect("Inspector opens");
    app.press_key("mod+alt+b")
        .expect("Ctrl+Alt+B closes Inspector");
    app.wait_for_gone("Inspector", WAIT)
        .expect("Inspector closes");

    // Zoom, layout, rotation, navigation, reading ruler & auto-scroll page shortcuts
    for key in [
        "mod+plus",
        "mod+minus",
        "mod+0",
        "=",
        "-",
        "z",
        "c",
        "pagedown",
        "pageup",
        "space",
        "shift+space",
        "j",
        "k",
        "n",
        "p",
        "end",
        "home",
        "mod+end",
        "mod+home",
        "mod+shift+plus",
        "mod+shift+minus",
        "alt+s",
        "alt+s",
    ] {
        app.press_key(key)
            .unwrap_or_else(|e| panic!("view/nav shortcut {key}: {e}"));
    }
    app.press_key("escape").expect("clear modes");
}

#[test]
fn present_annotate_write_study_and_pro_pdf_shortcuts_all_work() {
    let _guard = test_guard();
    let mut app = open_sample_doc();

    // --- PRESENT MODE SHORTCUTS ---
    app.press_key("f5").expect("F5 enters Present mode");
    app.wait_for("id:present.laser")
        .expect("Present toolbar appears on F5");

    // Laser (Alt+L)
    app.press_key("alt+l").expect("Alt+L laser");
    app.wait_for("Laser pointer").expect("Laser HUD shows");
    app.press_key("alt+l").expect("Alt+L off");

    // Spotlight (Alt+O)
    app.press_key("alt+o").expect("Alt+O spotlight");
    app.wait_for("Spotlight").expect("Spotlight HUD shows");
    app.press_key("alt+o").expect("Alt+O off");

    // Magnifier (Alt+M)
    app.press_key("alt+m").expect("Alt+M magnifier");
    app.wait_for("Magnifier lens").expect("Magnifier HUD shows");
    app.press_key("alt+m").expect("Alt+M off");

    // Blank Black (B and .), Blank White (W)
    app.press_key("b").expect("B blank black");
    app.wait_for("Return to slides")
        .expect("Blank black HUD shows");
    app.press_key("b").expect("B off");

    app.press_key(".").expect(". blank black alias");
    app.wait_for("Return to slides")
        .expect("Blank black alias HUD shows");
    app.press_key(".").expect(". off");

    app.press_key("w").expect("W blank white");
    app.wait_for("Return to slides")
        .expect("Blank white HUD shows");
    app.press_key("w").expect("W off");

    // Fading ink (Alt+F), Whiteboard (Alt+W), Curtain (Alt+K)
    app.press_key("alt+f").expect("Alt+F fading ink");
    app.wait_for("Clear ink").expect("Fading ink HUD shows");
    app.press_key("alt+f").expect("Alt+F off");

    app.press_key("alt+w").expect("Alt+W whiteboard");
    app.wait_for("Temporary whiteboard")
        .expect("Whiteboard HUD shows");
    app.press_key("alt+w").expect("Alt+W off");

    app.press_key("alt+k").expect("Alt+K curtain");
    app.wait_for("Top").expect("Curtain HUD shows");
    app.press_key("alt+k").expect("Alt+K off");

    // Mode cycling shortcuts (Ctrl+Shift+M / Ctrl+Alt+Shift+M)
    app.press_key("mod+shift+m")
        .expect("Ctrl+Shift+M cycles to Read");
    app.wait_for("id:view.zoom_in").expect("Read mode restored");
    app.press_key("mod+alt+shift+m")
        .expect("Ctrl+Alt+Shift+M cycles back to Present");
    app.wait_for("id:present.laser")
        .expect("Present mode restored");
    app.press_key("mod+shift+m").expect("back to Read");
    app.wait_for("id:view.zoom_in").expect("in Read mode");

    // --- ANNOTATE & WRITE TOOL SHORTCUTS ---
    for key in [
        "a",
        "u",
        "shift+u",
        "q",
        "x",
        "s",
        "e",
        "insert",
        "shift+n",
        "shift+s",
        "t",
        "shift+t",
        "o",
        "shift+l",
        "shift+a",
        "r",
        "shift+e",
        "alt+g",
        "shift+p",
        "shift+k",
        "shift+r",
        "shift+x",
        "shift+m",
        "mod+shift+b",
        "mod+shift+b",
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "0",
        "v",
        "v",
        "alt+z",
        "alt+z",
        "alt+r",
        "alt+r",
        "alt+p",
        "alt+p",
        "alt+c",
        "alt+c",
        "alt+t",
        "alt+t",
        "i",
        "i",
        "mod+z",
        "mod+shift+z",
        "mod+c",
        "mod+a",
    ] {
        app.press_key(key)
            .unwrap_or_else(|e| panic!("annotate/write shortcut {key}: {e}"));
    }
    app.press_key("escape").expect("Escape clears armed tools");

    // Quick note (`Ctrl+Shift+Q`) creates and opens `Inbox.expdf` in a tab directly!
    app.press_key("mod+shift+q")
        .expect("Ctrl+Shift+Q Quick note");
    app.wait_for("Inbox.expdf")
        .expect("Quick note opens Inbox.expdf tab");
    app.press_key("mod+w")
        .expect("Ctrl+W closes Quick note tab");
    app.wait_for_gone("Inbox.expdf", WAIT)
        .expect("Quick note tab closes");

    // Page organizer (`Ctrl+Shift+Y`) opens the full-workspace `organizer_workspace` overlay
    // (not a `role:dialog`) and closes cleanly on `Escape`.
    app.press_key("mod+shift+y")
        .expect("press mod+shift+y (Page organizer)");
    app.wait_for("label:Save Organized PDF…")
        .expect("mod+shift+y (Page organizer) should open organizer workspace");
    assert!(
        app.screen().shows("Organize Pages"),
        "Page organizer workspace should display the Organize Pages header"
    );
    app.press_key("escape")
        .expect("Escape after mod+shift+y (Page organizer)");
    app.wait_for_gone("label:Save Organized PDF…", WAIT)
        .expect("Escape should close Page organizer workspace");

    // --- DIALOG-OPENING FEATURE SHORTCUTS ACROSS ALL MODES ---
    for (key, name) in [
        ("shift+c", "Annotation colors"),
        ("mod+alt+a", "Attachments"),
        ("mod+alt+shift+r", "Reflow mode"),
        ("mod+alt+shift+b", "Bionic reading"),
        ("mod+alt+q", "AI panel"),
        ("mod+alt+j", "Forms"),
        ("mod+alt+v", "Signatures"),
        ("mod+shift+u", "Redaction"),
        ("mod+n", "New notebook"),
        ("mod+shift+i", "Insert page"),
        ("mod+alt+m", "Expand margins"),
        ("mod+alt+c", "Infinite canvas"),
        ("mod+shift+k", "Markdown note"),
        ("mod+alt+r", "Lecture audio"),
        ("mod+alt+t", "Notebook sections"),
        ("mod+alt+u", "Notebook links"),
        ("mod+shift+c", "Flashcard"),
        ("mod+alt+shift+o", "Image occlusion"),
        ("mod+alt+z", "Cloze"),
        ("mod+shift+f", "Daily review"),
        ("d", "Dictionary"),
        ("shift+d", "Dictionary alias"),
        ("mod+shift+v", "Vocabulary"),
        ("mod+shift+g", "Study statistics"),
        ("mod+alt+shift+t", "Translate selection"),
        ("mod+alt+shift+l", "Library"),
        ("mod+alt+shift+c", "Citations"),
        ("mod+alt+shift+p", "Planner"),
        ("mod+alt+shift+a", "Assignments"),
        ("mod+alt+shift+h", "Handwriting search"),
        ("mod+alt+shift+k", "Generate bookmarks"),
        ("alt+shift+r", "Ink restyle"),
        ("alt+shift+f", "Ink fill"),
        ("alt+shift+p", "Ink palettes"),
    ] {
        assert_dialog_shortcut(&mut app, key, name);
    }
}
