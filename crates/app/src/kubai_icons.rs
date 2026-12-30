//! Switchable Kubai vector icon packs (`Kubai Layered`, `Kubai Duotone`, and `Kubai Line`)
//! powered by `kubai-icons-nsh` with native canvas rendering and hover motion.
//!
//! Maps every canonical toolbar command ID (all 186 atlas IDs plus `"markdown.display_width"`)
//! and every [`ShellIcon`] chrome glyph to verified `kubai_icons::{layered, duotone, line}`
//! symbols, respecting Day/Night appearance and both Monochrome and Luminous jewel tints.

use kubai_icons_nsh::{
    DuotoneSource, LayeredSource, LayeredVariant, LineSource, LineVariant, duotone, duotone_icon,
    layered, layered_icon, line, line_icon,
};
use nsh_core::prelude::*;

use crate::shell::app_menu::ShellIcon;

/// Visual style variant for the switchable Kubai vector icon packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum KubaiStyle {
    /// Multi-layer shaded Kubai vector icons with hover motion.
    Layered,
    /// Two-tone Kubai vector icons with hover motion.
    Duotone,
    /// Crisp outline Kubai vector icons with hover motion.
    Line,
}

/// Resolves an adaptive theme color to the active appearance's [`Hsla`].
fn resolve_hsla(tint: impl Fn() -> AdaptiveColor) -> Hsla {
    color(tint())
}

/// Computes a subdued secondary tone for Duotone and `LineDuo` icons in dark mode so the
/// body layer keeps clean depth instead of mixing toward white on dark surfaces.
#[must_use]
fn dark_duotone_light(ink: Hsla) -> Hsla {
    hsla(
        ink.h,
        (ink.s * 0.78).clamp(0.0, 1.0),
        (ink.l * 0.45).clamp(0.18, 0.52),
        1.0,
    )
}

/// Renders a Kubai icon in `style` with graceful fallback when an individual symbol is not
/// present in `layered` or `duotone`.
#[allow(clippy::too_many_arguments)]
fn render_kubai(
    style: KubaiStyle,
    layered_src: Option<LayeredSource>,
    duotone_src: Option<DuotoneSource>,
    line_src: LineSource,
    size: f32,
    filled: bool,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> AnyElement {
    match style {
        KubaiStyle::Layered => {
            if let Some(src) = layered_src {
                let variant = if filled {
                    LayeredVariant::Color
                } else {
                    LayeredVariant::Soft
                };
                layered_icon()
                    .icon(src)
                    .size(size)
                    .variant(variant)
                    .active(filled)
                    .color(move || Some(resolve_hsla(tint)))
                    .into_element()
            } else {
                let variant = if filled {
                    LineVariant::Fill
                } else {
                    LineVariant::Outline
                };
                line_icon()
                    .icon(line_src)
                    .size(size)
                    .stroke_width(1.9)
                    .variant(variant)
                    .color(move || Some(resolve_hsla(tint)))
                    .into_element()
            }
        }
        KubaiStyle::Duotone => {
            if filled {
                line_icon()
                    .icon(line_src)
                    .size(size)
                    .stroke_width(1.9)
                    .variant(LineVariant::Fill)
                    .color(move || Some(resolve_hsla(tint)))
                    .into_element()
            } else if let Some(src) = duotone_src {
                duotone_icon()
                    .icon(src)
                    .size(size)
                    .color(move || Some(resolve_hsla(tint)))
                    .light_color(move || dark().then(|| dark_duotone_light(resolve_hsla(tint))))
                    .into_element()
            } else {
                line_icon()
                    .icon(line_src)
                    .size(size)
                    .stroke_width(1.9)
                    .variant(LineVariant::LineDuo)
                    .color(move || Some(resolve_hsla(tint)))
                    .light_color(move || dark().then(|| dark_duotone_light(resolve_hsla(tint))))
                    .into_element()
            }
        }
        KubaiStyle::Line => {
            let variant = if filled {
                LineVariant::Fill
            } else {
                LineVariant::Outline
            };
            line_icon()
                .icon(line_src)
                .size(size)
                .stroke_width(1.85)
                .variant(variant)
                .color(move || Some(resolve_hsla(tint)))
                .into_element()
        }
    }
}

/// Returns whether the Kubai icon packs provide a toolbar icon for `item_id`.
#[must_use]
pub(crate) fn has_toolbar_icon(item_id: &str) -> bool {
    line_toolbar_icon(item_id).is_some()
}

/// Renders a Kubai vector toolbar icon for `(style, item_id)` at `size` points square,
/// tinted reactively with `tint` (honoring Monochrome, Luminous, Disabled, and Day/Night states).
pub(crate) fn kubai_toolbar_icon(
    style: KubaiStyle,
    item_id: &str,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> Option<AnyElement> {
    let line_src = LineSource::from(line_toolbar_icon(item_id)?);
    let layered_src = layered_toolbar_icon(item_id).map(LayeredSource::from);
    let duotone_src = duotone_toolbar_icon(item_id).map(DuotoneSource::from);
    Some(render_kubai(
        style,
        layered_src,
        duotone_src,
        line_src,
        size,
        false,
        tint,
    ))
}

/// Renders a Kubai vector shell chrome icon for `(style, icon)` at `size` points square,
/// tinted reactively with `tint`.
pub(crate) fn kubai_shell_icon(
    style: KubaiStyle,
    icon: ShellIcon,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> AnyElement {
    let line_src = LineSource::from(line_shell_icon(icon));
    let layered_src = layered_shell_icon(icon).map(LayeredSource::from);
    let duotone_src = duotone_shell_icon(icon).map(DuotoneSource::from);
    let filled = matches!(icon, ShellIcon::BookmarkFilled);
    render_kubai(
        style,
        layered_src,
        duotone_src,
        line_src,
        size,
        filled,
        tint,
    )
}

/// Maps every [`ShellIcon`] to its verified Kubai `layered` icon (`None` falls back to `line`).
fn layered_shell_icon(icon: ShellIcon) -> Option<&'static layered::Icon> {
    Some(match icon {
        ShellIcon::SidebarLeft | ShellIcon::SidebarLeftClassic => layered::sidebar(),
        ShellIcon::SidebarRight | ShellIcon::SidebarRightClassic => layered::split_view(),
        ShellIcon::RailPages => layered::files(),
        ShellIcon::RailOutline => layered::list_ordered(),
        ShellIcon::RailBookmarks | ShellIcon::BookmarkFilled => layered::bookmark(),
        ShellIcon::RailFavorites => layered::star(),
        ShellIcon::RailAnnotations => layered::highlighter(),
        ShellIcon::RailSearch => layered::search(),
        ShellIcon::RailLibrary => layered::library(),
        ShellIcon::RailUpdate => layered::download(),
        ShellIcon::RailSettings => layered::settings(),
        ShellIcon::CloseX => return None,
        ShellIcon::Trash => layered::trash(),
        ShellIcon::ThemeSun => layered::sun(),
        ShellIcon::ThemeMoon => layered::moon(),
    })
}

/// Maps every [`ShellIcon`] to its verified Kubai `duotone` icon (`None` falls back to `line`).
fn duotone_shell_icon(icon: ShellIcon) -> Option<&'static duotone::Icon> {
    Some(match icon {
        ShellIcon::SidebarLeft => duotone::sidebar(),
        ShellIcon::SidebarRight | ShellIcon::SidebarRightClassic => duotone::panel_right(),
        ShellIcon::SidebarLeftClassic => duotone::panel_left_close(),
        ShellIcon::RailPages => duotone::files(),
        ShellIcon::RailOutline => duotone::table_of_contents(),
        ShellIcon::RailBookmarks | ShellIcon::BookmarkFilled => duotone::bookmark(),
        ShellIcon::RailFavorites => duotone::star(),
        ShellIcon::RailAnnotations => duotone::highlighter(),
        ShellIcon::RailSearch => duotone::search(),
        ShellIcon::RailLibrary => duotone::library(),
        ShellIcon::RailUpdate => duotone::download(),
        ShellIcon::RailSettings => duotone::settings(),
        ShellIcon::CloseX => return None,
        ShellIcon::Trash => duotone::trash(),
        ShellIcon::ThemeSun => duotone::sun(),
        ShellIcon::ThemeMoon => duotone::moon(),
    })
}

/// Maps every [`ShellIcon`] to its verified Kubai `line` icon.
fn line_shell_icon(icon: ShellIcon) -> &'static line::Icon {
    match icon {
        ShellIcon::SidebarLeft => line::panel_left_open(),
        ShellIcon::SidebarRight => line::panel_right(),
        ShellIcon::SidebarLeftClassic => line::panel_left_close(),
        ShellIcon::SidebarRightClassic => line::panel_right_close(),
        ShellIcon::RailPages => line::files(),
        ShellIcon::RailOutline => line::table_of_contents(),
        ShellIcon::RailBookmarks | ShellIcon::BookmarkFilled => line::bookmark(),
        ShellIcon::RailFavorites => line::star(),
        ShellIcon::RailAnnotations => line::highlighter(),
        ShellIcon::RailSearch => line::search(),
        ShellIcon::RailLibrary => line::library(),
        ShellIcon::RailUpdate => line::download(),
        ShellIcon::RailSettings => line::settings(),
        ShellIcon::CloseX => line::x(),
        ShellIcon::Trash => line::trash(),
        ShellIcon::ThemeSun => line::sun(),
        ShellIcon::ThemeMoon => line::moon(),
    }
}

/// Maps all 186 canonical toolbar IDs (plus `"markdown.display_width"`) to verified Kubai `layered` icons.
#[allow(clippy::too_many_lines)]
fn layered_toolbar_icon(item_id: &str) -> Option<&'static layered::Icon> {
    Some(match item_id {
        // Modes and toolbar utility
        "mode.read" | "markdown.mode.read" => layered::book_open(),
        "mode.annotate" | "markup.highlight" | "ink.pen_highlighter" => layered::highlighter(),
        "mode.write" | "ink.pen_fountain" => layered::pen_tool(),
        "mode.study" => layered::graduation_cap(),
        "mode.present" => layered::presentation(),
        "mode.markdown" | "notebook.markdown" | "markdown.format.code_block" => {
            layered::file_code()
        }
        "toolbar.customize" => layered::sliders(),

        // View, zoom, layout, and navigation
        "view.zoom_out" => layered::zoom_out(),
        "view.zoom_in" | "present.magnifier" => layered::zoom_in(),
        "view.fit_width" | "markdown.display_width" => layered::arrow_left_right(),
        "view.fit_page" => layered::maximize(),
        "view.layout_single" => layered::file(),
        "view.layout_facing" => layered::columns(),
        "view.toggle_continuous" => layered::scroll(),
        "view.reflow_mode" => layered::wrap_text(),
        "view.bionic_reading" => layered::eye(),
        "view.reading_theme" => layered::appearance(),
        "view.cad_mode" | "ink.compass" => layered::compass_drawing(),
        "view.full_screen" | "notebook.expand_margins" => layered::expand(),
        "view.auto_scroll" => layered::arrow_up_down(),
        "view.reading_ruler" | "ink.ruler" => layered::ruler(),
        "go.first_page" => layered::skip_back(),
        "go.last_page" => layered::skip_forward(),
        "go.screen_up" => layered::chevrons_up(),
        "go.screen_down" => layered::chevrons_down(),

        // Find, library, AI, forms, tools, and workspace
        "find.open" => layered::search(),
        "library.open" => layered::library(),
        "library.knowledge_graph" => layered::network(),
        "tools.snapshot" => layered::crop(),
        "tools.visual_search" => layered::image_search(),
        "tools.ocr" => layered::scan_text(),
        "tools.plugins" => layered::puzzle(),
        "tools.screencast" => layered::video(),
        "ai.panel" | "ink.beautify" => layered::sparkles(),
        "ai.quiz" => layered::quiz(),
        "ai.study_materials" => layered::book_sparkle(),
        "ai.extract" => layered::file_sparkle(),
        "forms.fill" => layered::clipboard_check(),
        "workspace.sync_share" => layered::cloud_sync(),
        "workspace.live_relay" => layered::radio_tower(),

        // Document, file, bookmark, outline, and history edits
        "document.attachments" => layered::paperclip(),
        "document.signatures" => layered::signature(),
        "document.page_organizer" | "notebook.template_packs" => layered::layout_dashboard(),
        "document.compare" => layered::file_diff(),
        "document.extract_tables" => layered::file_spreadsheet(),
        "document.print_production" => layered::printer(),
        "document.camera_scan" => layered::camera(),
        "document.redact" | "study.occlusion" => layered::eye_off(),
        "document.edit_content" => layered::file_text(),
        "document.bates_headers" => layered::hash(),
        "document.security" => layered::shield_lock(),
        "file.export_convert" | "annotate.export" | "study.export" => layered::export(),
        "bookmark.add" => layered::bookmark_plus(),
        "outline.add" | "study.assignments" => layered::list_checks(),
        "outline.generate" | "ink.restyle" => layered::wand(),
        "outline.import_export" => layered::sync(),
        "edit.undo" => layered::undo(),
        "edit.redo" => layered::redo(),

        // Text markup and annotations
        "annotate.block_select" => layered::text_select(),
        "markup.underline" => layered::underline(),
        "markup.squiggly" | "present.fading_ink" => layered::pencil_sparkle(),
        "markup.strikeout" => layered::strikethrough(),
        "markup.replace" => layered::text_split(),
        "markup.insert" => layered::text_cursor(),
        "annotate.note" => layered::message_square(),
        "annotate.sticky" => layered::sticky_note(),
        "annotate.text_box" => layered::type_(),
        "annotate.typewriter" => layered::typewriter(),
        "annotate.callout" => layered::message_circle(),
        "annotate.line" | "ink.pen_pencil" | "markdown.mode.edit" => layered::pencil(),
        "annotate.arrow" => layered::arrow_up_right(),
        "annotate.rectangle" | "ink.eraser_area" => layered::square(),
        "annotate.ellipse" => layered::circle(),
        "annotate.polygon" => layered::hexagon(),
        "annotate.polyline" => layered::chart_line(),
        "annotate.cloud" => layered::cloud(),
        "annotate.regular_polygon" => layered::pentagon(),
        "annotate.star" => layered::star(),
        "annotate.stamp" => layered::stamp(),
        "annotate.colors" | "ink.palettes" => layered::palette(),
        "annotate.margin_notes" => layered::sticky_notes(),
        "annotate.list" | "markdown.format.list" => layered::list(),
        "annotate.transfer" => layered::share(),
        "annotate.import" => layered::import(),
        "annotate.report" => layered::file_chart(),
        "annotate.history" => layered::history(),
        "annotate.flatten" => layered::layers(),
        "annotate.measure" => layered::tape_measure(),
        "annotate.grading" => layered::award(),
        "annotate.cut" => layered::scissors(),
        "annotate.paste" => layered::clipboard_paste(),
        "annotate.delete" => layered::trash(),

        // Ink studio and pens
        "ink.pen_ballpoint" => layered::pen(),
        "ink.pen_brush" => layered::paintbrush(),
        "ink.pen_calligraphy" => layered::feather(),
        "ink.pen_marker" => layered::stylus(),
        "ink.eraser_stroke" | "ink.eraser_highlighter" => layered::eraser(),
        "ink.lasso" => layered::cursor(),
        "ink.tape" => layered::tape_roll(),
        "ink.protractor" => layered::protractor(),
        "ink.zoom_pad" => layered::focus(),
        "ink.straighten" => layered::pencil_ruler(),
        "ink.symmetry" => layered::mirror(),
        "ink.handwriting_search" => layered::file_search(),
        "ink.pattern_brush" => layered::paint_roller(),
        "ink.handwriting_to_text" => layered::spell_check(),
        "ink.math_to_latex" | "markdown.format.math" => layered::sigma(),
        "ink.replay" => layered::play(),
        "ink.fill" => layered::paint_bucket(),
        "ink.eyedropper" => layered::pipette(),
        "ink.vectorize" => layered::shapes(),

        // Notebooks
        "notebook.new" => layered::notebook_pen(),
        "notebook.planner" => layered::calendar_days(),
        "notebook.versions" => layered::git_branch(),
        "notebook.insert_page" => layered::file_plus(),
        "notebook.infinite" => layered::infinity(),
        "notebook.text_block" => layered::notepad(),
        "notebook.insert_image" => layered::file_image(),
        "notebook.sections" => layered::notebook(),
        "notebook.links" => layered::link(),
        "notebook.quick_note" => layered::sticky_note_plus(),
        "notebook.audio" => layered::mic(),
        "notebook.audio_transcript" => layered::subtitles(),
        "notebook.condense_slides" => layered::slideshow(),
        "notebook.export_pdf" | "markdown.export_pdf" => layered::file_pdf(),

        // Study tools
        "study.flashcard" => layered::flashcards(),
        "study.daily_review" => layered::calendar_check(),
        "study.cloze" => layered::braces(),
        "study.dictionary" => layered::book_marked(),
        "study.vocabulary" => layered::book_stack(),
        "study.language_learning" => layered::languages(),
        "study.translate_selection" => layered::languages_sparkle(),
        "study.highlight_summary" => layered::clipboard_sparkle(),
        "study.read_aloud" => layered::volume(),
        "study.statistics" => layered::chart_bar(),
        "study.exam_mode" => layered::certificate(),
        "study.excerpt_board" => layered::clipboard(),
        "study.export_anki" => layered::cloud_upload(),
        "study.import_anki" => layered::download(),

        // Presentation tools
        "present.classroom" => layered::school(),
        "present.presenter_view" => layered::projector_screen(),
        "present.curtain" => layered::curtains(),
        "present.whiteboard" => layered::whiteboard(),
        "present.blank_black" => layered::monitor_off(),
        "present.blank_white" => layered::monitor(),
        "present.laser" => layered::target(),
        "present.spotlight" => layered::spotlight(),

        // Markdown workspace
        "markdown.mode.split" => layered::split_view(),
        "markdown.font_decrease" | "markdown.font_increase" => layered::text_size(),
        "markdown.format.bold" => layered::bold(),
        "markdown.format.italic" => layered::italic(),
        "markdown.format.heading" => layered::heading(),
        "markdown.format.code" => layered::code(),
        "markdown.format.quote" => layered::quote(),
        "markdown.format.link" => layered::link_2(),
        "markdown.format.table" => layered::table(),
        "markdown.save" => layered::save(),
        "markdown.save_as" => layered::file_down(),
        "markdown.reload" => layered::rotate_cw(),

        _ => return None,
    })
}

/// Maps toolbar IDs to verified Kubai `duotone` icons (`None` falls back to `LineVariant::LineDuo`).
#[allow(clippy::too_many_lines)]
fn duotone_toolbar_icon(item_id: &str) -> Option<&'static duotone::Icon> {
    Some(match item_id {
        // Modes and toolbar utility
        "mode.read" | "markdown.mode.read" => duotone::book_open(),
        "mode.annotate" | "markup.highlight" | "ink.pen_highlighter" => duotone::highlighter(),
        "mode.write" | "ink.pen_fountain" | "ink.pen_calligraphy" => duotone::pen_tool(),
        "mode.study" => duotone::graduation_cap(),
        "mode.present" => duotone::presentation(),
        "mode.markdown" | "notebook.markdown" => duotone::file_code(),
        "toolbar.customize" => duotone::sliders(),

        // View, zoom, layout, and navigation
        "view.zoom_out" => duotone::zoom_out(),
        "view.zoom_in" | "present.magnifier" => duotone::zoom_in(),
        "view.fit_width" | "markdown.display_width" => duotone::arrow_left_right(),
        "view.fit_page" => duotone::maximize(),
        "view.layout_single" => duotone::file(),
        "view.layout_facing" => duotone::columns(),
        "view.toggle_continuous" => duotone::scroll(),
        "view.reflow_mode" => duotone::wrap_text(),
        "view.bionic_reading" => duotone::eye(),
        "view.reading_theme" | "annotate.colors" | "ink.palettes" => duotone::appearance(),
        "view.cad_mode" => duotone::grid(),
        "view.full_screen" => duotone::fullscreen(),
        "view.auto_scroll" => duotone::arrow_up_down(),
        "view.reading_ruler" | "annotate.line" | "ink.ruler" => duotone::ruler(),
        "go.first_page" => duotone::skip_back(),
        "go.last_page" => duotone::skip_forward(),
        "go.screen_up" => duotone::circle_arrow_up(),
        "go.screen_down" => duotone::circle_arrow_down(),

        // Find, library, AI, forms, tools, and workspace
        "find.open" => duotone::search(),
        "library.open" => duotone::library(),
        "library.knowledge_graph" => duotone::network(),
        "tools.snapshot" => duotone::crop(),
        "tools.visual_search" => duotone::search_sparkle(),
        "tools.ocr" => duotone::scan_text(),
        "tools.plugins" => duotone::puzzle(),
        "tools.screencast" => duotone::video(),
        "ai.panel" | "ink.beautify" => duotone::sparkles(),
        "ai.quiz" | "ai.study_materials" => duotone::bot(),
        "ai.extract" | "present.fading_ink" => duotone::sparkle(),
        "forms.fill" => duotone::clipboard_check(),
        "workspace.sync_share" => duotone::cloud_sync(),
        "workspace.live_relay" => duotone::radio_tower(),

        // Document, file, bookmark, outline, and history edits
        "document.signatures" => duotone::signature(),
        "document.page_organizer" => duotone::layout_grid(),
        "document.compare" => duotone::file_diff(),
        "document.extract_tables" => duotone::file_spreadsheet(),
        "document.print_production" => duotone::printer(),
        "document.camera_scan" => duotone::camera(),
        "document.redact" | "study.occlusion" => duotone::eye_off(),
        "document.edit_content" => duotone::file_text(),
        "document.bates_headers" => duotone::hash(),
        "document.security" => duotone::shield(),
        "file.export_convert" | "markdown.export_pdf" => duotone::file_up(),
        "bookmark.add" => duotone::bookmark_plus(),
        "outline.add" => duotone::list_todo(),
        "outline.generate" | "ink.restyle" => duotone::wand(),
        "outline.import_export" | "markup.replace" => duotone::sync(),
        "edit.undo" => duotone::undo(),
        "edit.redo" => duotone::redo(),

        // Text markup and annotations
        "annotate.block_select" | "ink.lasso" => duotone::cursor(),
        "markup.underline" => duotone::underline(),
        "markup.squiggly" => duotone::remove_formatting(),
        "markup.strikeout" => duotone::strikethrough(),
        "markup.insert" => duotone::text_cursor(),
        "annotate.note" => duotone::message_square(),
        "annotate.sticky" => duotone::sticky_note(),
        "annotate.text_box" => duotone::type_(),
        "annotate.typewriter" => duotone::typewriter(),
        "annotate.callout" => duotone::message_circle(),
        "annotate.arrow" => duotone::square_arrow_up_right(),
        "annotate.rectangle"
        | "annotate.polygon"
        | "annotate.regular_polygon"
        | "ink.vectorize" => duotone::shapes(),
        "annotate.ellipse" => duotone::circle_dot(),
        "annotate.polyline" => duotone::chart_line(),
        "annotate.cloud" => duotone::cloud(),
        "annotate.star" => duotone::star(),
        "annotate.stamp" => duotone::badge_verified(),
        "annotate.margin_notes" => duotone::sticky_notes(),
        "annotate.list" => duotone::layout_list(),
        "annotate.transfer" => duotone::share_2(),
        "annotate.import" => duotone::download(),
        "annotate.export" | "study.export" => duotone::upload(),
        "annotate.report" => duotone::file_chart(),
        "annotate.history" => duotone::history(),
        "annotate.flatten" => duotone::layers(),
        "annotate.measure" | "ink.tape" => duotone::tape_measure(),
        "annotate.grading" => duotone::award(),
        "annotate.cut" => duotone::scissors(),
        "annotate.paste" => duotone::clipboard_paste(),
        "annotate.delete" => duotone::trash(),

        // Ink studio and pens
        "ink.pen_ballpoint" => duotone::pen(),
        "ink.pen_pencil" => duotone::pencil(),
        "ink.pen_brush" => duotone::paintbrush(),
        "ink.pen_marker" => duotone::stylus(),
        "ink.eraser_stroke" | "ink.eraser_highlighter" => duotone::eraser(),
        "ink.eraser_area" => duotone::delete(),
        "ink.protractor" | "ink.straighten" => duotone::triangle_ruler(),
        "ink.compass" => duotone::compass(),
        "ink.zoom_pad" => duotone::focus(),
        "ink.symmetry" => duotone::mirror(),
        "ink.handwriting_search" => duotone::file_search(),
        "ink.pattern_brush" => duotone::paint_roller(),
        "ink.handwriting_to_text" => duotone::spell_check(),
        "ink.math_to_latex" | "markdown.format.math" => duotone::sigma(),
        "ink.replay" => duotone::play(),
        "ink.fill" => duotone::paint_bucket(),
        "ink.eyedropper" => duotone::pipette(),

        // Notebooks
        "notebook.new" => duotone::notebook_pen(),
        "notebook.planner" => duotone::calendar_days(),
        "notebook.template_packs" => duotone::layout_template(),
        "notebook.versions" => duotone::git_branch(),
        "notebook.insert_page" => duotone::file_plus(),
        "notebook.expand_margins" => duotone::expand(),
        "notebook.text_block" => duotone::notepad(),
        "notebook.insert_image" => duotone::file_image(),
        "notebook.sections" => duotone::notebook(),
        "notebook.links" | "markdown.format.link" => duotone::link(),
        "notebook.quick_note" => duotone::message_square_plus(),
        "notebook.audio" => duotone::mic(),
        "notebook.audio_transcript" => duotone::subtitles(),
        "notebook.condense_slides" => duotone::slideshow(),
        "notebook.export_pdf" | "markdown.save_as" => duotone::file_down(),

        // Study tools
        "study.flashcard" => duotone::playing_cards(),
        "study.daily_review" => duotone::calendar_check(),
        "study.cloze" | "markdown.format.code_block" => duotone::braces(),
        "study.dictionary" => duotone::book_text(),
        "study.vocabulary" => duotone::book_stack(),
        "study.language_learning" | "study.translate_selection" => duotone::globe(),
        "study.highlight_summary" | "study.assignments" => duotone::list_checks(),
        "study.read_aloud" => duotone::volume(),
        "study.statistics" => duotone::chart_bar(),
        "study.exam_mode" => duotone::certificate(),
        "study.excerpt_board" => duotone::clipboard(),
        "study.export_anki" => duotone::cloud_upload(),
        "study.import_anki" => duotone::cloud_download(),

        // Presentation tools
        "present.classroom" => duotone::school(),
        "present.presenter_view" => duotone::projector_screen(),
        "present.curtain" => duotone::panel_bottom(),
        "present.whiteboard" => duotone::whiteboard(),
        "present.blank_black" | "present.blank_white" => duotone::monitor(),
        "present.laser" => duotone::crosshair(),
        "present.spotlight" => duotone::flashlight(),

        // Markdown workspace
        "markdown.mode.split" => duotone::split_view(),
        "markdown.mode.edit" => duotone::square_pen(),
        "markdown.font_decrease" | "markdown.font_increase" => duotone::text_size(),
        "markdown.format.bold" => duotone::bold(),
        "markdown.format.italic" => duotone::italic(),
        "markdown.format.heading" => duotone::heading(),
        "markdown.format.code" => duotone::code(),
        "markdown.format.list" => duotone::list(),
        "markdown.format.quote" => duotone::quote(),
        "markdown.format.table" => duotone::table(),
        "markdown.save" => duotone::save(),
        "markdown.reload" => duotone::rotate_cw(),

        _ => return None,
    })
}

/// Maps all 186 canonical toolbar IDs (plus `"markdown.display_width"`) to verified Kubai `line` icons.
#[allow(clippy::too_many_lines)]
fn line_toolbar_icon(item_id: &str) -> Option<&'static line::Icon> {
    Some(match item_id {
        // Modes and toolbar utility
        "mode.read" => line::book_open(),
        "mode.annotate" | "markup.highlight" | "ink.pen_highlighter" => line::highlighter(),
        "mode.write" | "ink.pen_fountain" => line::pen_tool(),
        "mode.study" | "study.exam_mode" => line::graduation_cap(),
        "mode.present" => line::presentation(),
        "mode.markdown" | "notebook.markdown" => line::file_code(),
        "toolbar.customize" => line::sliders(),

        // View, zoom, layout, and navigation
        "view.zoom_out" => line::zoom_out(),
        "view.zoom_in" | "present.magnifier" => line::zoom_in(),
        "view.fit_width" => line::arrow_left_right(),
        "view.fit_page" => line::maximize(),
        "view.layout_single" => line::file(),
        "view.layout_facing" => line::columns(),
        "view.toggle_continuous" => line::scroll(),
        "view.reflow_mode" => line::wrap_text(),
        "view.bionic_reading" => line::eye(),
        "view.reading_theme" => line::contrast(),
        "view.cad_mode" => line::grid(),
        "view.full_screen" => line::fullscreen(),
        "view.auto_scroll" => line::arrow_up_down(),
        "view.reading_ruler" | "annotate.measure" | "ink.ruler" => line::ruler(),
        "go.first_page" => line::chevron_first(),
        "go.last_page" => line::chevron_last(),
        "go.screen_up" => line::chevrons_up(),
        "go.screen_down" => line::chevrons_down(),

        // Find, library, AI, forms, tools, and workspace
        "find.open" => line::search(),
        "library.open" => line::library(),
        "library.knowledge_graph" => line::network(),
        "tools.snapshot" => line::crop(),
        "tools.visual_search" => line::scan_search(),
        "tools.ocr" => line::scan_text(),
        "tools.plugins" => line::puzzle(),
        "tools.screencast" => line::video(),
        "ai.panel" => line::sparkles(),
        "ai.quiz" => line::brain_ai(),
        "ai.study_materials" => line::book_ai(),
        "ai.extract" => line::file_text_ai(),
        "forms.fill" => line::clipboard_check(),
        "workspace.sync_share" => line::cloud_sync(),
        "workspace.live_relay" => line::radio_tower(),

        // Document, file, bookmark, outline, and history edits
        "document.attachments" => line::paperclip(),
        "document.signatures" => line::signature(),
        "document.page_organizer" => line::layout_grid(),
        "document.compare" => line::file_diff(),
        "document.extract_tables" => line::file_spreadsheet(),
        "document.print_production" => line::printer(),
        "document.camera_scan" => line::camera(),
        "document.redact" | "study.occlusion" => line::eye_off(),
        "document.edit_content" => line::file_text(),
        "document.bates_headers" => line::hash(),
        "document.security" => line::shield_lock(),
        "file.export_convert" | "annotate.export" | "study.export" => line::export(),
        "bookmark.add" => line::bookmark_plus(),
        "outline.add" => line::list_plus(),
        "outline.generate" | "ink.beautify" => line::wand_sparkles(),
        "outline.import_export" => line::sync(),
        "edit.undo" => line::undo(),
        "edit.redo" => line::redo(),

        // Text markup and annotations
        "annotate.block_select" | "study.cloze" => line::text_select(),
        "markup.underline" => line::underline(),
        "markup.squiggly" => line::line_squiggle(),
        "markup.strikeout" => line::strikethrough(),
        "markup.replace" | "ink.handwriting_to_text" => line::spell_check(),
        "markup.insert" => line::text_cursor_input(),
        "annotate.note" => line::message_square_text(),
        "annotate.sticky" | "notebook.quick_note" => line::sticky_note(),
        "annotate.text_box" => line::type_square(),
        "annotate.typewriter" => line::keyboard(),
        "annotate.callout" => line::message_circle(),
        "annotate.line" => line::minus(),
        "annotate.arrow" => line::arrow_up_right(),
        "annotate.rectangle" => line::square(),
        "annotate.ellipse" => line::circle(),
        "annotate.polygon" => line::hexagon(),
        "annotate.polyline" => line::spline(),
        "annotate.cloud" => line::cloud(),
        "annotate.regular_polygon" => line::pentagon(),
        "annotate.star" => line::star(),
        "annotate.stamp" => line::stamp(),
        "annotate.colors" | "ink.palettes" => line::palette(),
        "annotate.margin_notes" => line::sticky_notes(),
        "annotate.list" => line::layout_list(),
        "annotate.transfer" => line::share_2(),
        "annotate.import" => line::import(),
        "annotate.report" => line::file_chart(),
        "annotate.history" => line::history(),
        "annotate.flatten" => line::layers(),
        "annotate.grading" => line::award(),
        "annotate.cut" => line::scissors(),
        "annotate.paste" => line::clipboard_paste(),
        "annotate.delete" => line::trash(),

        // Ink studio and pens
        "ink.pen_ballpoint" => line::pen(),
        "ink.pen_pencil" => line::pencil(),
        "ink.pen_brush" => line::paintbrush(),
        "ink.pen_calligraphy" => line::feather(),
        "ink.pen_marker" => line::stylus(),
        "ink.eraser_stroke" => line::eraser(),
        "ink.eraser_area" => line::square_dashed(),
        "ink.eraser_highlighter" => line::eraser_ai(),
        "ink.lasso" => line::lasso(),
        "ink.tape" => line::pin(),
        "ink.protractor" => line::protractor(),
        "ink.compass" => line::compass_drawing(),
        "ink.zoom_pad" => line::focus(),
        "ink.straighten" => line::pencil_ruler(),
        "ink.symmetry" => line::split(),
        "ink.handwriting_search" => line::text_search(),
        "ink.pattern_brush" => line::paint_roller(),
        "ink.math_to_latex" | "markdown.format.math" => line::sigma(),
        "ink.replay" => line::play(),
        "ink.restyle" => line::wand(),
        "ink.fill" => line::paint_bucket(),
        "ink.eyedropper" => line::pipette(),
        "ink.vectorize" => line::vector_polygon(),

        // Notebooks
        "notebook.new" => line::notebook_pen(),
        "notebook.planner" => line::calendar_days(),
        "notebook.template_packs" => line::layout_template(),
        "notebook.versions" => line::git_branch(),
        "notebook.insert_page" => line::file_plus(),
        "notebook.expand_margins" => line::expand(),
        "notebook.infinite" => line::infinity(),
        "notebook.text_block" => line::notepad(),
        "notebook.insert_image" => line::image_plus(),
        "notebook.sections" => line::notebook_tabs(),
        "notebook.links" => line::link(),
        "notebook.audio" => line::mic(),
        "notebook.audio_transcript" => line::subtitles(),
        "notebook.condense_slides" => line::layers_minus(),
        "notebook.export_pdf" | "markdown.export_pdf" => line::file_output(),

        // Study tools
        "study.flashcard" => line::wallet_cards(),
        "study.daily_review" => line::calendar_check(),
        "study.dictionary" => line::book_a(),
        "study.vocabulary" => line::book_stack(),
        "study.language_learning" => line::languages(),
        "study.translate_selection" => line::languages_ai(),
        "study.highlight_summary" => line::clipboard_list(),
        "study.assignments" => line::list_checks(),
        "study.read_aloud" => line::volume_2(),
        "study.statistics" => line::chart_bar(),
        "study.excerpt_board" => line::clipboard(),
        "study.export_anki" => line::cloud_upload(),
        "study.import_anki" => line::cloud_download(),

        // Presentation tools
        "present.classroom" => line::school(),
        "present.presenter_view" => line::projector_screen(),
        "present.curtain" => line::curtains(),
        "present.whiteboard" => line::whiteboard(),
        "present.fading_ink" => line::pencil_sparkles(),
        "present.blank_black" => line::monitor_off(),
        "present.blank_white" => line::monitor(),
        "present.laser" => line::target(),
        "present.spotlight" => line::lightbulb(),

        // Markdown workspace
        "markdown.mode.read" => line::book_open_text(),
        "markdown.mode.split" => line::split_view(),
        "markdown.mode.edit" => line::square_pen(),
        "markdown.font_decrease" => line::a_arrow_down(),
        "markdown.font_increase" => line::a_arrow_up(),
        "markdown.display_width" => line::move_horizontal(),
        "markdown.format.bold" => line::bold(),
        "markdown.format.italic" => line::italic(),
        "markdown.format.heading" => line::heading(),
        "markdown.format.code" => line::code(),
        "markdown.format.code_block" => line::square_code(),
        "markdown.format.list" => line::list(),
        "markdown.format.quote" => line::quote(),
        "markdown.format.link" => line::link_2(),
        "markdown.format.table" => line::table(),
        "markdown.save" => line::save(),
        "markdown.save_as" => line::save_all(),
        "markdown.reload" => line::rotate_cw(),

        _ => return None,
    })
}

/// Verifies that `item_id` resolves and renders valid SVG output across all mapped Kubai styles.
#[cfg(test)]
pub(crate) fn assert_toolbar_icon_renders(item_id: &str) {
    let line_icon = line_toolbar_icon(item_id)
        .unwrap_or_else(|| panic!("missing Kubai line icon for toolbar ID {item_id}"));
    let line_svg = line_icon
        .look(line::Variant::Outline, 1.85)
        .svg(&line::paint([0x25, 0x63, 0xEB]));
    assert!(
        line_svg.starts_with("<svg ") && line_svg.ends_with("</svg>"),
        "malformed Kubai line SVG for {item_id}"
    );
    if let Some(icon) = layered_toolbar_icon(item_id) {
        let mut paint = layered::paint([0x25, 0x63, 0xEB]);
        paint.variant = layered::Variant::Soft;
        let svg = icon.svg(&paint);
        assert!(
            svg.starts_with("<svg ") && svg.ends_with("</svg>"),
            "malformed Kubai layered SVG for {item_id}"
        );
    }
    if let Some(icon) = duotone_toolbar_icon(item_id) {
        let svg = icon.svg(&duotone::paint([0x25, 0x63, 0xEB]));
        assert!(
            svg.starts_with("<svg ") && svg.ends_with("</svg>"),
            "malformed Kubai duotone SVG for {item_id}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_SHELL_ICONS: [ShellIcon; 18] = [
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

    #[test]
    fn every_shell_icon_maps_and_renders_valid_kubai_svgs() {
        let mut layered_paint = layered::paint([0x53, 0x93, 0xFF]);
        layered_paint.variant = layered::Variant::Soft;
        let duotone_paint = duotone::paint([0x5A, 0x76, 0xF2]);
        let line_paint = line::paint([0x18, 0x18, 0x1B]);

        for icon in ALL_SHELL_ICONS {
            let line_svg = line_shell_icon(icon)
                .look(line::Variant::Outline, 1.85)
                .svg(&line_paint);
            assert!(
                line_svg.starts_with("<svg ") && line_svg.ends_with("</svg>"),
                "malformed Kubai line SVG for shell icon {icon:?}"
            );
            if let Some(layered_icon) = layered_shell_icon(icon) {
                let svg = layered_icon.svg(&layered_paint);
                assert!(
                    svg.starts_with("<svg ") && svg.ends_with("</svg>"),
                    "malformed Kubai layered SVG for shell icon {icon:?}"
                );
            }
            if let Some(duotone_icon) = duotone_shell_icon(icon) {
                let svg = duotone_icon.svg(&duotone_paint);
                assert!(
                    svg.starts_with("<svg ") && svg.ends_with("</svg>"),
                    "malformed Kubai duotone SVG for shell icon {icon:?}"
                );
            }
        }
    }

    #[test]
    fn markdown_display_width_and_unknown_ids_behave_cleanly() {
        assert!(has_toolbar_icon("markdown.display_width"));
        assert_toolbar_icon_renders("markdown.display_width");
        assert!(!has_toolbar_icon("nonexistent.command.id"));
    }

    #[test]
    fn dark_duotone_light_subdues_bright_ink_cleanly() {
        let bright = hsla(0.6, 0.8, 0.9, 1.0);
        let subdued = dark_duotone_light(bright);
        assert!(subdued.l < bright.l);
        assert!((0.18..=0.52).contains(&subdued.l));
        assert!((subdued.a - 1.0).abs() < f32::EPSILON);
    }
}
