//! Phase 7 Pro PDF, CAD View, Extended Outline Actions, Calibrated Measurement, Compare,
//! Table/Figure Extraction, Screencast Recording, and Grading Suite UI
//! (`O.1`–`O.3`, `O.5`–`O.10`, `O.17`–`O.19`, `O.24`, `R.18`, `R.26`, `B.12`, `A.23`, `F.15`,
//! `F.16`, `L.4`, `G.9`–`G.13`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ecclesia_core::bates::{BatesConfig, BatesPosition, apply_bates_to_pdf};
use ecclesia_core::cad::{
    CadBackgroundMode, CadDetectResult, CadEnhanceMode, CadEnhanceOverride, CadLineWeights,
    cad_enhance_active, cad_layers, detect_cad_pdf,
};
use ecclesia_core::compress::{CompressionProfile, CompressionSettings, compress_pdf};
use ecclesia_core::edit::{Change, Operation};
use ecclesia_core::edit_content::{
    ReplacementImage, SignatureGuard, TextBoxAlign, TextRunEdit, edit_text_run, extract_image,
    list_page_images, replace_image,
};
use ecclesia_core::export_doc::{
    DocumentExportOptions, ExportPageRange, ImageInput, PageBreakMarkers, PdfPaperSize,
    RasterExportOptions, RasterFormat, collect_sorted_image_paths, images_to_pdf, pdf_to_docx,
    pdf_to_images, pdf_to_markdown,
};
use ecclesia_core::headers::{
    BATES_OCG, HEADER_FOOTER_OCG, HeaderFooterSpec, TemplateContext, WATERMARK_OCG,
    WatermarkContent, WatermarkLayer, WatermarkSpec, apply_headers_footers, apply_watermark,
    remove_ocg_overlays,
};
use ecclesia_core::page_ops::PageApplyScope;
use ecclesia_core::print_prod::{
    inspect_separations, preflight_page, read_output_intents, summarize_pixmap_ink,
};
use ecclesia_core::redact::{
    PatternCase, RedactionMark, RedactionOptions, RedactionPattern, RedactionVerification,
    VerificationHit, apply_redactions, mark_from_text_layout, verify_redaction,
};
use ecclesia_features::compare::{compare_pdfs, export_compare_html, export_compare_pdf};
use ecclesia_features::extract::{
    ExtractedFigure, ExtractedTable, extract_figures, extract_tables, render_figure_png,
    table_to_csv, table_to_markdown,
};
use ecclesia_features::grading::{
    AnswerKeyItem, CommentBank, CommentInsertKind, GradingStampKind, Rubric, RubricCriterion,
    RubricLevel, SavedComment, StudentSubmission, SubmissionBatch, TextMultilineMode,
    WorksheetFieldKind, WorksheetFieldSpec, build_worksheet_pdf, create_final_score_stamp,
    create_grading_stamp, discover_submission_pdfs, export_student_copy, grading_stamp_changes,
    recalculate_scores,
};
use ecclesia_features::measure::{
    LengthUnit, MeasureTool, ViewportScale, format_measurement, measure_angle_deg, measure_area,
    measure_distance, measure_perimeter, to_annotation,
};
use ecclesia_features::outline_extra::actions::{
    LaunchTrust, NamedAction, OutlineAction, UriMapMode, WindowOpenMode,
};
use ecclesia_mupdf::{Background, Matrix, PagePoint, PageRect};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

use super::ai_ui::{labeled_field, pill_button, status_caption};
use super::page_organizer_ui::OrganizerUiState;
use super::security_ui::{
    SecurityUiState, derived_pdf_filename, paths_refer_to_same_file, security_panel_body,
};
use crate::list_dialog::{card, list_dialog};
use crate::panes::Panes;
use crate::scroll_bar::popup_scroll;
use crate::settings::{self, Live, write_atomically};
use crate::settings_window::{segment_owned, segmented};
use crate::workspaces::Workspaces;

/// `settings.toml` key for global CAD drawing enhancement (`"auto"`, `"on"`, `"off"`).
pub(crate) const CAD_ENHANCE_MODE: &str = "cad_enhance_mode";
/// `settings.toml` key for CAD background style (`"light"` or `"blueprint"`).
pub(crate) const CAD_BACKGROUND_MODE: &str = "cad_background_mode";
/// `settings.toml` key for CAD line weight mode (`"respect"` or `"uniform"`).
pub(crate) const CAD_LINE_WEIGHTS: &str = "cad_line_weights";

/// Which Phase 7 Pro PDF dialog is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ProPdfDialog {
    /// No Pro PDF modal open.
    #[default]
    None,
    /// Page organizer, thumbnail drag reorder, split, merge, crop (`O.1`–`O.3`, `R.18`).
    Organizer,
    /// Edit text runs, replace images, true redaction, convert/export (`O.5`-`O.7`, `O.9`, `O.10`).
    EditAndExport,
    /// AES-256 encryption, permissions, unlock, and hidden-data sanitization (`O.19`).
    ProtectSecurity,
    /// PDF compression and stream optimization (`O.8`).
    CompressPdf,
    /// Bates numbering & headers/footers/watermarks (`O.17`, `O.18`).
    BatesHeaders,
    /// Print production preflight & CAD view (`O.24`, `R.26`).
    PreflightCad,
    /// PDF Compare & Table/Figure Extraction (`F.15`, `F.16`).
    CompareExtract,
    /// Calibrated Vector Measurement (`A.23`).
    Measure,
    /// Screen & Pen Screencast Recorder (`L.4`).
    Screencast,
    /// Grading Stamps, Rubric, Comment Bank, Batch & Worksheet Maker (`G.9`–`G.13`).
    Grading,
    /// Extended Outline Actions editor/inspector (`B.12`).
    OutlineAction,
}

fn comment_bank_path() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-grading"))
        .join("comment_bank.json")
}

/// Parses global [`CadEnhanceMode`] from settings.
pub(crate) fn cad_mode_from_live(live: Live) -> CadEnhanceMode {
    live.read(|s| match s.text(CAD_ENHANCE_MODE).unwrap_or("auto") {
        "off" => CadEnhanceMode::Off,
        "on" => CadEnhanceMode::On,
        _ => CadEnhanceMode::Auto,
    })
}

/// Parses global [`CadBackgroundMode`] from settings.
pub(crate) fn cad_background_from_live(live: Live) -> CadBackgroundMode {
    live.read(|s| match s.text(CAD_BACKGROUND_MODE).unwrap_or("light") {
        "blueprint" => CadBackgroundMode::DarkBlueprint,
        _ => CadBackgroundMode::LightPaper,
    })
}

/// Parses global [`CadLineWeights`] from settings.
pub(crate) fn cad_weights_from_live(live: Live) -> CadLineWeights {
    live.read(|s| match s.text(CAD_LINE_WEIGHTS).unwrap_or("respect") {
        "uniform" => CadLineWeights::UniformThin,
        _ => CadLineWeights::RespectWeights,
    })
}

/// Sub-tab inside [`ProPdfDialog::EditAndExport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EditExportTab {
    /// Edit text run (`O.5`).
    #[default]
    Text,
    /// Embedded image replace/extract (`O.6`).
    Images,
    /// True redaction mark + permanent apply (`O.7`).
    Redact,
    /// Batch Images<->PDF and Markdown/DOCX export (`O.9`, `O.10`).
    Convert,
}

/// Page scope used when scanning for redaction marks in [`ProPdfDialog::EditAndExport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RedactScanScope {
    /// Scan every page of the active PDF.
    #[default]
    AllPages,
    /// Scan only the currently visible page.
    CurrentPage,
}

/// Sub-tab inside [`ProPdfDialog::Grading`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GradingTab {
    /// Grading stamps + Rubric scoring (`G.9`, `G.10`).
    #[default]
    StampsAndRubric,
    /// Reusable comment bank (`G.11`).
    CommentBank,
    /// Batch student submissions (`G.12`).
    Batch,
    /// Fillable worksheet & answer-key generator (`G.13`).
    Worksheet,
}

/// A dragged measurement segment `(page, x1, y1, x2, y2)` in PDF page points.
type MeasuredSegment = (usize, f32, f32, f32, f32);

/// Persistent UI state for all Phase 7 Pro PDF, CAD, Compare, Measure, Screencast, Grading & Outline Actions tools.
#[derive(Clone, Copy)]
pub(crate) struct ProPdfUiState {
    active_dialog: Signal<ProPdfDialog>,
    status: Signal<String>,
    organizer_ui: OrganizerUiState,
    edit_tab: Signal<EditExportTab>,
    text_find_old: Signal<String>,
    text_replace_new: Signal<String>,
    redact_pattern: Signal<String>,
    redact_marks: Stored<BTreeMap<PathBuf, Vec<RedactionMark>>>,
    redact_rev: Signal<u64>,
    redact_scope: Signal<RedactScanScope>,
    redact_busy: Signal<bool>,
    compress_profile: Signal<CompressionProfile>,
    compress_busy: Signal<bool>,
    security: SecurityUiState,
    bates_prefix: Signal<String>,
    bates_start: Signal<String>,
    header_center: Signal<String>,
    watermark_text: Signal<String>,
    cad_override: Signal<CadEnhanceOverride>,
    cad_detect: Signal<CadDetectResult>,
    cad_layer_names: Signal<Vec<String>>,
    preflight_report: Signal<String>,
    compare_summary: Signal<String>,
    compare_other_path: Stored<Option<PathBuf>>,
    extracted_tables: Stored<Vec<ExtractedTable>>,
    extracted_figures: Stored<Vec<ExtractedFigure>>,
    extract_rev: Signal<u64>,
    measure_tool: Signal<MeasureTool>,
    measure_unit: Signal<LengthUnit>,
    measure_pts_per_unit: Signal<String>,
    measure_last: Signal<String>,
    measure_active: Signal<bool>,
    measured_segment: Signal<Option<MeasuredSegment>>,
    screencast_running: Signal<bool>,
    grading_tab: Signal<GradingTab>,
    rubric: Stored<Rubric>,
    rubric_rev: Signal<u64>,
    comment_bank: Stored<CommentBank>,
    comment_bank_loaded: Stored<bool>,
    comment_draft: Signal<String>,
    comment_shortcut: Signal<String>,
    batch: Stored<Option<SubmissionBatch>>,
    batch_rev: Signal<u64>,
    worksheet_title: Signal<String>,
    worksheet_answer: Signal<String>,
    outline_uri_input: Signal<String>,
    outline_uri_preview: Signal<String>,
}

impl ProPdfUiState {
    /// Allocates reactive state for Phase 7 features.
    pub(crate) fn new() -> Self {
        let mut rubric = Rubric {
            title: "Default Rubric".to_owned(),
            ..Rubric::default()
        };
        rubric.criteria.push(RubricCriterion {
            id: "c1".to_owned(),
            title: "Accuracy & Reasoning".to_owned(),
            max_points: 10.0,
            levels: vec![
                RubricLevel {
                    label: "Ecclesia".to_owned(),
                    points: 10.0,
                    description: "Complete and rigorous solution".to_owned(),
                },
                RubricLevel {
                    label: "Good".to_owned(),
                    points: 7.0,
                    description: "Minor arithmetic gap".to_owned(),
                },
                RubricLevel {
                    label: "Needs Work".to_owned(),
                    points: 4.0,
                    description: "Incomplete justification".to_owned(),
                },
            ],
        });
        Self {
            active_dialog: signal(ProPdfDialog::None),
            status: signal(String::new()),
            organizer_ui: OrganizerUiState::new(),
            edit_tab: signal(EditExportTab::Text),
            text_find_old: signal(String::new()),
            text_replace_new: signal(String::new()),
            redact_pattern: signal(String::new()),
            redact_marks: stored(BTreeMap::new()),
            redact_rev: signal(0),
            redact_scope: signal(RedactScanScope::AllPages),
            redact_busy: signal(false),
            compress_profile: signal(CompressionProfile::Ebook),
            compress_busy: signal(false),
            security: SecurityUiState::new(),
            bates_prefix: signal("DOC-".to_owned()),
            bates_start: signal("1".to_owned()),
            header_center: signal("Page {page} of {pages}".to_owned()),
            watermark_text: signal("CONFIDENTIAL".to_owned()),
            cad_override: signal(CadEnhanceOverride::Auto),
            cad_detect: signal(CadDetectResult::default()),
            cad_layer_names: signal(Vec::new()),
            preflight_report: signal(String::new()),
            compare_summary: signal(String::new()),
            compare_other_path: stored(None),
            extracted_tables: stored(Vec::new()),
            extracted_figures: stored(Vec::new()),
            extract_rev: signal(0),
            measure_tool: signal(MeasureTool::Distance),
            measure_unit: signal(LengthUnit::Millimeters),
            measure_pts_per_unit: signal(default_ppu_string(LengthUnit::Millimeters)),
            measure_last: signal(String::new()),
            measure_active: signal(false),
            measured_segment: signal(None),
            screencast_running: signal(false),
            grading_tab: signal(GradingTab::StampsAndRubric),
            rubric: stored(rubric),
            rubric_rev: signal(0),
            comment_bank: stored(CommentBank::default()),
            comment_bank_loaded: stored(false),
            comment_draft: signal(String::new()),
            comment_shortcut: signal("!1".to_owned()),
            batch: stored(None),
            batch_rev: signal(0),
            worksheet_title: signal("Practice Worksheet".to_owned()),
            worksheet_answer: signal("x = 3".to_owned()),
            outline_uri_input: signal("#page=1".to_owned()),
            outline_uri_preview: signal(String::new()),
        }
    }

    /// True if any Pro PDF modal is open (native canvas HWND must hide underneath).
    pub(crate) fn any_dialog_open(self) -> bool {
        self.active_dialog.get() != ProPdfDialog::None
    }

    /// True if the full-workspace Organize Pages view is open.
    pub(crate) fn is_organizer_open(self) -> bool {
        self.active_dialog.get() == ProPdfDialog::Organizer
    }

    /// Returns the reactive Organize Pages workspace state.
    pub(crate) fn organizer_ui(self) -> OrganizerUiState {
        self.organizer_ui
    }

    /// Returns the staged redaction marks scoped to `path` (reactive via `redact_rev`).
    #[must_use]
    pub(crate) fn active_redact_marks_for(self, path: &Path) -> Vec<RedactionMark> {
        let _rev = self.redact_rev.get();
        self.redact_marks
            .with(|by_doc| by_doc.get(path).cloned().unwrap_or_default())
    }

    /// True if CAD enhancement is active on the current document (`R.26`).
    pub(crate) fn is_cad_active(self, live: Live) -> bool {
        cad_enhance_active(
            self.cad_detect.get(),
            cad_mode_from_live(live),
            self.cad_override.get(),
        )
    }

    /// True if Calibrated Measurement mode is toggled on (`A.23`).
    pub(crate) fn is_measure_active(self) -> bool {
        self.measure_active.get()
    }

    /// Exits Calibrated Measurement mode and closes the Measure dialog if open (`A.23`).
    pub(crate) fn clear_measure(self) {
        self.measure_active.set(false);
        if self.active_dialog.get_untracked() == ProPdfDialog::Measure {
            self.active_dialog.set(ProPdfDialog::None);
        }
    }

    /// Stores a real segment dragged on the page canvas in measure mode and opens/refreshes the
    /// Measure readout with the calibrated distance in the selected unit (`A.23`).
    pub(crate) fn record_canvas_measure(self, page: usize, x1: f32, y1: f32, x2: f32, y2: f32) {
        self.measured_segment.set(Some((page, x1, y1, x2, y2)));
        let tool = self.measure_tool.get_untracked();
        let unit = self.measure_unit.get_untracked();
        let ppu_raw = self.measure_pts_per_unit.get_untracked();
        let scale = build_measure_scale(unit, &ppu_raw);
        let readout = format_segment_readout(tool, &scale, page, x1, y1, x2, y2);
        self.measure_last.set(readout);
        self.active_dialog.set(ProPdfDialog::Measure);
    }

    /// True if Screencast Recording is running (`L.4`).
    pub(crate) fn is_screencast_active(self) -> bool {
        self.screencast_running.get()
    }

    /// Closes open Pro PDF modal, clearing sensitive security inputs and mode caches.
    pub(crate) fn close(self) {
        let current = self.active_dialog.get_untracked();
        if current == ProPdfDialog::Measure {
            self.measure_active.set(false);
        } else if current == ProPdfDialog::Organizer {
            self.organizer_ui.on_close();
        } else if current == ProPdfDialog::ProtectSecurity {
            self.security.clear_secrets();
        }
        self.active_dialog.set(ProPdfDialog::None);
    }

    /// Opens `dialog` and initializes its data from the active pane's PDF.
    pub(crate) fn open_dialog(self, dialog: ProPdfDialog, panes: Panes) {
        self.status.set(String::new());
        if dialog == ProPdfDialog::Measure {
            let next = !self.measure_active.get_untracked();
            self.measure_active.set(next);
            if next {
                if let Some((page, x1, y1, x2, y2)) = self.measured_segment.get_untracked() {
                    let tool = self.measure_tool.get_untracked();
                    let unit = self.measure_unit.get_untracked();
                    let ppu_raw = self.measure_pts_per_unit.get_untracked();
                    let scale = build_measure_scale(unit, &ppu_raw);
                    self.measure_last
                        .set(format_segment_readout(tool, &scale, page, x1, y1, x2, y2));
                } else {
                    self.measure_last.set(String::new());
                }
                self.active_dialog.set(ProPdfDialog::Measure);
            } else {
                self.active_dialog.set(ProPdfDialog::None);
            }
            return;
        }
        if dialog == ProPdfDialog::ProtectSecurity {
            self.security.status.set(String::new());
        }
        if let Some(path) = panes.active().tabs.shown_path() {
            match dialog {
                ProPdfDialog::Organizer => {
                    self.organizer_ui
                        .load_document(&path, panes.active().pages.current());
                }
                ProPdfDialog::EditAndExport => {
                    self.edit_tab.set(EditExportTab::Text);
                }
                ProPdfDialog::PreflightCad => {
                    refresh_preflight_and_cad(self, &path, panes.active().pages.current());
                }
                ProPdfDialog::CompareExtract => {
                    refresh_extract(self, &path, panes.active().pages.current());
                }
                ProPdfDialog::Grading => {
                    self.ensure_comment_bank_loaded();
                }
                _ => {}
            }
        } else if dialog == ProPdfDialog::Grading {
            self.ensure_comment_bank_loaded();
        }
        self.active_dialog.set(dialog);
    }

    fn ensure_comment_bank_loaded(self) {
        if self.comment_bank_loaded.with(|loaded| {
            let was = *loaded;
            *loaded = true;
            was
        }) {
            return;
        }
        if let Ok(json) = std::fs::read_to_string(comment_bank_path())
            && let Ok(loaded) = CommentBank::import_json(&json)
        {
            self.comment_bank.with(|slot| *slot = loaded);
        }
    }

    /// Opens the Edit & Export modal directly on `tab`.
    pub(crate) fn open_edit_tab(self, tab: EditExportTab, panes: Panes) {
        self.status.set(String::new());
        self.edit_tab.set(tab);
        let _ = panes.active().tabs.shown_path();
        self.active_dialog.set(ProPdfDialog::EditAndExport);
    }

    /// Toggles CAD drawing enhancement override (`R.26`) cleanly ON/OFF without opening a modal.
    pub(crate) fn toggle_cad_mode(self, panes: Panes, live: Live) {
        let currently_active = untracked(|| self.is_cad_active(live));
        if let Some(path) = panes.active().tabs.shown_path() {
            refresh_preflight_and_cad(self, &path, panes.active().pages.current());
        }
        let next = if currently_active {
            CadEnhanceOverride::ForceOff
        } else {
            CadEnhanceOverride::ForceOn
        };
        self.cad_override.set(next);
    }
}

fn minimal_blank_pdf_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::new();
    out.extend_from_slice(b"%PDF-1.7\n");
    let mut push = |id: u32, body: &str| {
        offsets.push((id, out.len()));
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    push(1, "<< /Type /Catalog /Pages 2 0 R >>");
    push(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    push(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
    let xref_off = out.len();
    out.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for (_, off) in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n").as_bytes(),
    );
    out
}

fn refresh_preflight_and_cad(state: ProPdfUiState, path: &Path, page: usize) {
    let bytes = std::fs::read(path).unwrap_or_default();
    let detect = detect_cad_pdf(&bytes).unwrap_or_default();
    state.cad_detect.set(detect);
    let intents = read_output_intents(&bytes).unwrap_or_default();
    let seps = inspect_separations(&bytes, page).unwrap_or_default();
    let mut lines = Vec::new();
    lines.push(format!(
        "CAD detect: {:?} (score {})",
        detect.reason, detect.score
    ));
    lines.push(format!("OutputIntents: {}", intents.len()));
    for oi in &intents {
        lines.push(format!(
            "  - {} ({})",
            oi.output_condition_identifier, oi.subtype
        ));
    }
    lines.push(format!("Separations on p.{}: {}", page + 1, seps.len()));
    if let Ok(doc) = ecclesia_mupdf::Document::open(path) {
        if let Ok(layers) = cad_layers(&doc) {
            let names: Vec<String> = layers.into_iter().map(|l| l.name).collect();
            state.cad_layer_names.set(names);
        }
        if let Ok(p) = doc.load_page(page)
            && let Ok(pix) = p.render(&Matrix::scale(1.0, 1.0), Background::White)
        {
            let ink = summarize_pixmap_ink(&pix, 280.0);
            lines.push(format!(
                "Max TAC: {:.1}% | Over-limit ratio: {:.2}%",
                ink.max_tac_pct,
                ink.over_limit_ratio * 100.0
            ));
            let pf = preflight_page(&bytes, page).unwrap_or_default();
            lines.push(format!("Preflight issues: {}", pf.len()));
        }
    }
    state.preflight_report.set(lines.join("\n"));
}

fn refresh_extract(state: ProPdfUiState, path: &Path, page: usize) {
    if let Ok(doc) = ecclesia_mupdf::Document::open(path)
        && let Ok(p) = doc.load_page(page)
        && let Ok(stext) = p.text(None)
    {
        let layout = stext.layout();
        let tables = extract_tables(page, &layout);
        let figures = extract_figures(page, &layout, &[], &[]);
        state.extracted_tables.with(|slot| *slot = tables);
        state.extracted_figures.with(|slot| *slot = figures);
        state.extract_rev.update(|r| *r = r.wrapping_add(1));
    }
}

/// Mounts whichever Phase 7 Pro PDF dialog is active.
///
/// Note: [`ProPdfDialog::Organizer`] is mounted directly inside [`crate::shell`] as a full-window
/// full-window workspace overlay rather than a small popup dialog.
pub(crate) fn pro_pdf_dialogs(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    view()
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::EditAndExport,
            move || edit_export_dialog(state, panes, workspaces),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::ProtectSecurity,
            move || protect_security_dialog(state, panes),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::CompressPdf,
            move || compress_pdf_dialog(state, panes, workspaces),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::BatesHeaders,
            move || bates_headers_dialog(state, panes, workspaces),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::PreflightCad,
            move || preflight_cad_dialog(state, panes, live),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::CompareExtract,
            move || compare_extract_dialog(state, panes),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::Measure,
            move || measure_dialog(state, panes),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::Screencast,
            move || screencast_dialog(state),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::Grading,
            move || grading_dialog(state, panes, workspaces),
        ))
        .child(when(
            move || state.active_dialog.get() == ProPdfDialog::OutlineAction,
            move || outline_action_dialog(state),
        ))
}

fn edit_export_dialog(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let close = move || state.close();
    let tabs = segmented()
        .child(segment_owned(
            t!("pro.edit.tab_text"),
            move || state.edit_tab.get() == EditExportTab::Text,
            move || state.edit_tab.set(EditExportTab::Text),
        ))
        .child(segment_owned(
            t!("pro.edit.tab_images"),
            move || state.edit_tab.get() == EditExportTab::Images,
            move || state.edit_tab.set(EditExportTab::Images),
        ))
        .child(segment_owned(
            t!("pro.edit.tab_redact"),
            move || state.edit_tab.get() == EditExportTab::Redact,
            move || state.edit_tab.set(EditExportTab::Redact),
        ))
        .child(segment_owned(
            t!("pro.edit.tab_convert"),
            move || state.edit_tab.get() == EditExportTab::Convert,
            move || state.edit_tab.set(EditExportTab::Convert),
        ));

    let body = card(
        view()
            .w(px(620.0))
            .max_h(px(580.0))
            .p_4()
            .gap_3()
            .child(tabs)
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(when(
                move || state.edit_tab.get() == EditExportTab::Text,
                move || edit_text_view(state, panes, workspaces),
            ))
            .child(when(
                move || state.edit_tab.get() == EditExportTab::Images,
                move || edit_images_view(state, panes, workspaces),
            ))
            .child(when(
                move || state.edit_tab.get() == EditExportTab::Redact,
                move || edit_redact_view(state, panes, workspaces),
            ))
            .child(when(
                move || state.edit_tab.get() == EditExportTab::Convert,
                move || export_convert_view(state, panes, workspaces),
            ))
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.edit.title"), close, body)
}

fn edit_text_view(state: ProPdfUiState, panes: Panes, workspaces: Workspaces) -> impl IntoElement {
    let apply_text = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let old_txt = state.text_find_old.get_untracked();
        let new_txt = state.text_replace_new.get_untracked();
        let page = panes.active().pages.current();
        let bytes = std::fs::read(&path).unwrap_or_default();
        let edit = TextRunEdit {
            page,
            target_quads: Vec::new(),
            original_text: old_txt,
            replacement_text: new_txt,
            font_name: "Helvetica".to_owned(),
            font_size_pt: 11.0,
            color_rgb: [0.0, 0.0, 0.0],
            box_rect: PageRect {
                x0: 36.0,
                y0: 36.0,
                x1: 560.0,
                y1: 760.0,
            },
            align: TextBoxAlign::Left,
        };
        match edit_text_run(&bytes, &edit, SignatureGuard::AllowInvalidatingSignatures) {
            Ok(outcome) => {
                let answer = file_dialog()
                    .title(t!("pro.edit.save_text"))
                    .file_name("edited-text.pdf")
                    .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                    .save_file();
                spawn(async move {
                    if let Ok(Some(dest)) = answer.await
                        && write_atomically(&dest, &outcome.bytes).is_ok()
                    {
                        state.status.set(t!("pro.saved"));
                        workspaces.open_paths(vec![dest]);
                    }
                });
            }
            Err(err) => state.status.set(err.to_string()),
        }
    };

    view()
        .gap_2()
        .child(labeled_field(
            move || state.text_find_old.get(),
            move |v| state.text_find_old.set(v),
            t!("pro.edit.old_text_placeholder"),
            t!("pro.edit.old_text"),
        ))
        .child(labeled_field(
            move || state.text_replace_new.get(),
            move |v| state.text_replace_new.set(v),
            t!("pro.edit.new_text_placeholder"),
            t!("pro.edit.new_text"),
        ))
        .child(pill_button(t!("pro.edit.apply_text"), true, apply_text))
}

fn edit_images_view(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let list_and_replace = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let page = panes.active().pages.current();
        let bytes = std::fs::read(&path).unwrap_or_default();
        let imgs = list_page_images(&bytes, page).unwrap_or_default();
        state.status.set(t!("pro.images.found", count = imgs.len()));
        if let Some(first) = imgs.first().cloned() {
            let answer = file_dialog()
                .title(t!("pro.images.pick_replacement"))
                .filter(FileFilter::new(t!("filter.images"), ["jpg", "jpeg"]))
                .open_file();
            spawn(async move {
                let Ok(Some(img_path)) = answer.await else {
                    return;
                };
                let Ok(img_bytes) = std::fs::read(&img_path) else {
                    return;
                };
                let Ok(raw) = extract_image(&bytes, first.object_id) else {
                    return;
                };
                let rep = ReplacementImage::Jpeg {
                    width: raw.width.max(1),
                    height: raw.height.max(1),
                    bytes: img_bytes,
                };
                if let Ok(out) = replace_image(&bytes, page, &first.resource_name, &rep)
                    && let Ok(Some(dest)) = file_dialog()
                        .title(t!("pro.images.save"))
                        .file_name("replaced-image.pdf")
                        .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                        .save_file()
                        .await
                    && write_atomically(&dest, &out).is_ok()
                {
                    state.status.set(t!("pro.saved"));
                    workspaces.open_paths(vec![dest]);
                }
            });
        }
    };

    view()
        .gap_2()
        .child(status_caption(move || t!("pro.images.hint")))
        .child(pill_button(
            t!("pro.images.replace_first"),
            true,
            list_and_replace,
        ))
}

fn rects_nearly_equal(a: PageRect, b: PageRect) -> bool {
    const EPS_PT: f32 = 0.5;
    (a.x0 - b.x0).abs() <= EPS_PT
        && (a.y0 - b.y0).abs() <= EPS_PT
        && (a.x1 - b.x1).abs() <= EPS_PT
        && (a.y1 - b.y1).abs() <= EPS_PT
}

/// Merges `incoming` redaction marks into `existing`, skipping spatial/text duplicates and
/// returning the number of newly added marks.
#[must_use]
fn merge_dedup_redaction_marks(
    existing: &mut Vec<RedactionMark>,
    incoming: Vec<RedactionMark>,
) -> usize {
    let mut added = 0usize;
    for mark in incoming {
        let duplicate = existing.iter().any(|cur| {
            cur.page == mark.page
                && rects_nearly_equal(cur.rect, mark.rect)
                && cur.expected_removed_text == mark.expected_removed_text
        });
        if !duplicate {
            existing.push(mark);
            added += 1;
        }
    }
    added
}

/// Builds deduplicated case-insensitive verification patterns from every mark's removed text.
#[must_use]
fn build_mark_verification_patterns(marks: &[RedactionMark]) -> Vec<RedactionPattern> {
    let mut unique = BTreeSet::new();
    for mark in marks {
        if let Some(text) = mark.expected_removed_text.as_deref() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                unique.insert(trimmed.to_owned());
            }
        }
    }
    unique
        .into_iter()
        .map(|text| RedactionPattern::Literal {
            text,
            case: PatternCase::Insensitive,
        })
        .collect()
}

/// Outcome of applying redactions and verifying the rewritten PDF bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RedactionApplyOutcome {
    /// Output written; every page had extractable text and zero surviving hits were found.
    VerifiedClean,
    /// Output written with zero surviving hits, but one or more pages have no text layer
    /// and require visual inspection.
    CleanWithScannedPages { scanned_pages: Vec<usize> },
    /// Surviving hits were detected; output file was not written.
    VerificationFailed { hit_count: usize, locations: String },
    /// Verification checked zero targets; output file was not written.
    NoVerificationTargets,
}

/// Formats one verification hit location for user-facing status messages, converting zero-based
/// `"page:N"` identifiers to one-based `"page N+1"` labels.
#[must_use]
fn format_verification_location(raw: &str) -> String {
    if let Some(page_str) = raw.strip_prefix("page:")
        && let Ok(page_idx) = page_str.parse::<usize>()
    {
        return format!("page {}", page_idx + 1);
    }
    raw.to_owned()
}

/// Summarizes unique surviving hit locations in first-seen order (capped for status readability).
#[must_use]
fn format_verification_hit_locations(hits: &[VerificationHit]) -> String {
    const MAX_SHOWN: usize = 8;
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for hit in hits {
        let label = format_verification_location(&hit.location);
        if seen.insert(label.clone()) {
            unique.push(label);
        }
    }
    if unique.is_empty() {
        return "unknown location".to_owned();
    }
    if unique.len() <= MAX_SHOWN {
        unique.join(", ")
    } else {
        let shown = unique[..MAX_SHOWN].join(", ");
        format!("{shown} (+{} more)", unique.len() - MAX_SHOWN)
    }
}

/// Formats zero-based page indices as a comma-separated one-based page list (e.g. `"2, 5"`).
#[must_use]
fn format_page_number_list(pages: &[usize]) -> String {
    const MAX_SHOWN: usize = 8;
    let mut unique = BTreeSet::new();
    for &page in pages {
        unique.insert(page + 1);
    }
    let labels: Vec<String> = unique.into_iter().map(|p| p.to_string()).collect();
    if labels.len() <= MAX_SHOWN {
        labels.join(", ")
    } else {
        let shown = labels[..MAX_SHOWN].join(", ");
        format!("{shown} (+{} more)", labels.len() - MAX_SHOWN)
    }
}

/// Classifies a [`RedactionVerification`] report into an honest UI outcome.
#[must_use]
fn classify_redaction_verification(verification: &RedactionVerification) -> RedactionApplyOutcome {
    if !verification.remaining_hits.is_empty() {
        RedactionApplyOutcome::VerificationFailed {
            hit_count: verification.remaining_hits.len(),
            locations: format_verification_hit_locations(&verification.remaining_hits),
        }
    } else if verification.targets_checked == 0 {
        RedactionApplyOutcome::NoVerificationTargets
    } else if verification.has_unverified_scanned_pages() {
        RedactionApplyOutcome::CleanWithScannedPages {
            scanned_pages: verification.scanned_pages_without_text.clone(),
        }
    } else {
        RedactionApplyOutcome::VerifiedClean
    }
}

fn edit_redact_view(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let active_mark_count = move || {
        let _rev = state.redact_rev.get();
        let Some(path) = panes.active().tabs.shown_path() else {
            return 0usize;
        };
        state
            .redact_marks
            .with(|by_doc| by_doc.get(&path).map_or(0, Vec::len))
    };

    let mark_pattern = move |pat: Option<RedactionPattern>| {
        if state.redact_busy.get_untracked() {
            return;
        }
        let Some(path) = panes.active().tabs.shown_path() else {
            state.status.set(t!("pro_tools.hub.open_doc_hint"));
            return;
        };
        let pattern = match pat {
            Some(p) => p,
            None => {
                let raw = state.redact_pattern.get_untracked();
                if raw.trim().is_empty() {
                    state.status.set(t!("pro.redact.pattern_empty"));
                    return;
                }
                RedactionPattern::Literal {
                    text: raw,
                    case: PatternCase::Insensitive,
                }
            }
        };
        let scope = state.redact_scope.get_untracked();
        let active_page = panes.active().pages.current();
        let scan_path = path.clone();
        state.redact_busy.set(true);
        state.status.set(t!("pro_tools.hub.working"));
        spawn(async move {
            let res = blocking(move || -> Result<Vec<RedactionMark>, String> {
                let doc = ecclesia_mupdf::Document::open(&scan_path).map_err(|e| e.to_string())?;
                let page_count = doc.page_count().map_err(|e| e.to_string())?;
                let range = match scope {
                    RedactScanScope::AllPages => 0..page_count,
                    RedactScanScope::CurrentPage => {
                        if active_page < page_count {
                            active_page..(active_page + 1)
                        } else {
                            0..0
                        }
                    }
                };
                let mut found = Vec::new();
                for page_idx in range {
                    let page = doc.load_page(page_idx).map_err(|e| e.to_string())?;
                    let stext = page.text(None).map_err(|e| e.to_string())?;
                    found.extend(mark_from_text_layout(page_idx, &stext.layout(), &pattern));
                }
                Ok(found)
            })
            .await;
            let _ = state.redact_busy.try_set(false);
            match res {
                Ok(Ok(found)) => {
                    let (added, total) = state.redact_marks.with(|by_doc| {
                        let entry = by_doc.entry(path.clone()).or_default();
                        let added = merge_dedup_redaction_marks(entry, found);
                        (added, entry.len())
                    });
                    state.redact_rev.update(|r| *r = r.wrapping_add(1));
                    state
                        .status
                        .set(t!("pro.redact.scanned", added = added, total = total));
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let clear_marks = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        state.redact_marks.with(|by_doc| {
            by_doc.remove(&path);
        });
        state.redact_rev.update(|r| *r = r.wrapping_add(1));
        state.status.set(t!("pro.redact.cleared"));
    };

    let apply_perm = move || {
        if state.redact_busy.get_untracked() {
            return;
        }
        let Some(path) = panes.active().tabs.shown_path() else {
            state.status.set(t!("pro_tools.hub.open_doc_hint"));
            return;
        };
        let marks = state
            .redact_marks
            .with(|by_doc| by_doc.get(&path).cloned().unwrap_or_default());
        if marks.is_empty() {
            return;
        }
        let verify_patterns = build_mark_verification_patterns(&marks);
        if verify_patterns.is_empty() {
            state.status.set(t!("pro.redact.verify_failed_empty"));
            return;
        }
        let marks_count = marks.len();
        let suggested = derived_pdf_filename(&path, "redacted");
        let answer = file_dialog()
            .title(t!("pro.redact.save"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                let _ = state.status.try_set(t!("pro.redact.same_file_refused"));
                return;
            }
            let _ = state.redact_busy.try_set(true);
            let _ = state.status.try_set(t!("pro_tools.hub.working"));
            let src_for_worker = path.clone();
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<RedactionApplyOutcome, String> {
                let bytes = std::fs::read(&src_for_worker).map_err(|e| e.to_string())?;
                let out_bytes = apply_redactions(&bytes, &marks, &RedactionOptions::default())
                    .map_err(|e| e.to_string())?;
                let verification =
                    verify_redaction(&out_bytes, &verify_patterns).map_err(|e| e.to_string())?;
                let outcome = classify_redaction_verification(&verification);
                match outcome {
                    RedactionApplyOutcome::VerifiedClean
                    | RedactionApplyOutcome::CleanWithScannedPages { .. } => {
                        write_atomically(&dest_for_worker, &out_bytes)
                            .map_err(|e| e.to_string())?;
                    }
                    RedactionApplyOutcome::VerificationFailed { .. }
                    | RedactionApplyOutcome::NoVerificationTargets => {}
                }
                Ok(outcome)
            })
            .await;
            let _ = state.redact_busy.try_set(false);
            match res {
                Ok(Ok(RedactionApplyOutcome::VerifiedClean)) => {
                    state.redact_marks.with(|by_doc| {
                        by_doc.remove(&path);
                    });
                    state.redact_rev.update(|r| *r = r.wrapping_add(1));
                    let _ = state
                        .status
                        .try_set(t!("pro.redact.applied_verified", count = marks_count));
                    workspaces.open_paths(vec![dest]);
                }
                Ok(Ok(RedactionApplyOutcome::CleanWithScannedPages { scanned_pages })) => {
                    state.redact_marks.with(|by_doc| {
                        by_doc.remove(&path);
                    });
                    state.redact_rev.update(|r| *r = r.wrapping_add(1));
                    let _ = state.status.try_set(t!(
                        "pro.redact.applied_scanned_warning",
                        count = marks_count,
                        scanned_count = scanned_pages.len(),
                        pages = format_page_number_list(&scanned_pages)
                    ));
                    workspaces.open_paths(vec![dest]);
                }
                Ok(Ok(RedactionApplyOutcome::VerificationFailed {
                    hit_count,
                    locations,
                })) => {
                    let _ = state.status.try_set(t!(
                        "pro.redact.verify_failed_locations",
                        count = hit_count,
                        locations = locations
                    ));
                }
                Ok(Ok(RedactionApplyOutcome::NoVerificationTargets)) => {
                    let _ = state.status.try_set(t!("pro.redact.verify_failed_empty"));
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let scope_bar = segmented()
        .child(segment_owned(
            t!("pro.redact.scope_all"),
            move || state.redact_scope.get() == RedactScanScope::AllPages,
            move || state.redact_scope.set(RedactScanScope::AllPages),
        ))
        .child(segment_owned(
            t!("pro.redact.scope_current"),
            move || state.redact_scope.get() == RedactScanScope::CurrentPage,
            move || state.redact_scope.set(RedactScanScope::CurrentPage),
        ));

    let apply_button = button()
        .accessibility_label(t!("pro.redact.apply"))
        .disabled(move || active_mark_count() == 0 || state.redact_busy.get())
        .busy(move || state.redact_busy.get())
        .style_when(
            move || active_mark_count() == 0 || state.redact_busy.get(),
            |s| s.opacity(0.45),
        )
        .on_press(apply_perm)
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || theme().primary)
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(move || t!("pro.redact.apply"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        );

    let clear_button = button()
        .accessibility_label(t!("pro.redact.clear_marks"))
        .disabled(move || active_mark_count() == 0 || state.redact_busy.get())
        .style_when(
            move || active_mark_count() == 0 || state.redact_busy.get(),
            |s| s.opacity(0.45),
        )
        .on_press(clear_marks)
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || theme().secondary)
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(move || t!("pro.redact.clear_marks"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().secondary_foreground),
        );

    let preview_list = dynamic(move || {
        let marks = panes
            .active()
            .tabs
            .shown_path()
            .map(|p| state.active_redact_marks_for(&p))
            .unwrap_or_default();

        if marks.is_empty() {
            return view()
                .w_full()
                .p_2p5()
                .rounded(px(6.0))
                .bg(move || theme().muted)
                .child(
                    text(move || t!("pro.redact.preview_empty"))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                )
                .into_element();
        }

        let rows = view()
            .w_full()
            .p_2()
            .gap_1()
            .children(marks.into_iter().map(|mark| {
                let snippet = mark
                    .expected_removed_text
                    .unwrap_or_else(|| format!("({:.0}, {:.0})", mark.rect.x0, mark.rect.y0));
                view()
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(move || theme().background)
                    .child(
                        text(format!("p.{}: \"{snippet}\"", mark.page + 1))
                            .text_size(px(11.5))
                            .number_of_lines(1u32)
                            .text_color(move || theme().foreground),
                    )
            }));

        view()
            .w_full()
            .rounded(px(6.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().muted)
            .overflow_hidden()
            .child(popup_scroll(rows).max_h(px(140.0)).w_full())
            .into_element()
    });

    view()
        .gap_2()
        .child(scope_bar)
        .child(labeled_field(
            move || state.redact_pattern.get(),
            move |v| state.redact_pattern.set(v),
            t!("pro.redact.pattern_placeholder"),
            t!("pro.redact.pattern_label"),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(pill_button(t!("pro.redact.mark_text"), false, move || {
                    mark_pattern(None)
                }))
                .child(pill_button(t!("pro.redact.preset_ssn"), false, move || {
                    mark_pattern(Some(RedactionPattern::Ssn))
                }))
                .child(pill_button(
                    t!("pro.redact.preset_email"),
                    false,
                    move || mark_pattern(Some(RedactionPattern::Email)),
                ))
                .child(pill_button(
                    t!("pro.redact.preset_phone"),
                    false,
                    move || mark_pattern(Some(RedactionPattern::Phone)),
                ))
                .child(pill_button(
                    t!("pro.redact.preset_card"),
                    false,
                    move || mark_pattern(Some(RedactionPattern::CreditCard)),
                ))
                .child(clear_button)
                .child(apply_button),
        )
        .child(status_caption(move || {
            let count = active_mark_count();
            t!("pro.redact.marks_count", count = count)
        }))
        .child(preview_list)
}

fn export_convert_view(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let imgs_to_pdf = move || {
        let answer = file_dialog()
            .title(t!("pro.export.pick_images"))
            .filter(FileFilter::new(
                t!("filter.images"),
                ["png", "jpg", "jpeg", "bmp", "webp"],
            ))
            .open_files();
        spawn(async move {
            let Ok(paths) = answer.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let sorted = collect_sorted_image_paths(&paths);
            let inputs: Vec<ImageInput> = sorted
                .into_iter()
                .filter_map(|p| {
                    let bytes = std::fs::read(&p).ok()?;
                    let hint = p.file_name()?.to_string_lossy().into_owned();
                    Some(ImageInput::Encoded {
                        dpi: 150.0,
                        filename_hint: hint,
                        bytes,
                    })
                })
                .collect();
            if let Ok(pdf_bytes) = images_to_pdf(&inputs, PdfPaperSize::FitToImage, 0.0)
                && let Ok(Some(dest)) = file_dialog()
                    .title(t!("pro.export.save_pdf"))
                    .file_name("images.pdf")
                    .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                    .save_file()
                    .await
                && write_atomically(&dest, &pdf_bytes).is_ok()
            {
                state.status.set(t!("pro.saved"));
                workspaces.open_paths(vec![dest]);
            }
        });
    };

    let pdf_to_pngs = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.export.pick_folder"))
            .open_folder();
        spawn(async move {
            let Ok(Some(out_dir)) = answer.await else {
                return;
            };
            let opts = RasterExportOptions {
                format: RasterFormat::Png,
                dpi: 150.0,
                pages: ExportPageRange::All,
            };
            let bytes = std::fs::read(&path).unwrap_or_default();
            if let Ok(pages) = pdf_to_images(&bytes, &opts) {
                for img in &pages {
                    let dest = out_dir.join(format!("page-{:04}.png", img.page_index + 1));
                    let _ = write_atomically(&dest, &img.bytes);
                }
                state
                    .status
                    .set(t!("pro.export.images_done", count = pages.len()));
            }
        });
    };

    let to_md = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.export.markdown"))
            .file_name("exported.md")
            .filter(FileFilter::new("Markdown", ["md"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let bytes = std::fs::read(&path).unwrap_or_default();
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Document".to_owned());
            if let Ok(md) = pdf_to_markdown(
                &bytes,
                &DocumentExportOptions {
                    title,
                    page_breaks: PageBreakMarkers::Include,
                },
            ) && write_atomically(&dest, md.as_bytes()).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    let to_docx = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.export.docx"))
            .file_name("exported.docx")
            .filter(FileFilter::new("Word Document", ["docx"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let bytes = std::fs::read(&path).unwrap_or_default();
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Document".to_owned());
            if let Ok(docx) = pdf_to_docx(
                &bytes,
                &DocumentExportOptions {
                    title,
                    page_breaks: PageBreakMarkers::Include,
                },
            ) && write_atomically(&dest, &docx).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(pill_button(
            t!("pro.export.images_to_pdf"),
            false,
            imgs_to_pdf,
        ))
        .child(pill_button(
            t!("pro.export.pdf_to_images"),
            false,
            pdf_to_pngs,
        ))
        .child(pill_button(t!("pro.export.markdown"), false, to_md))
        .child(pill_button(t!("pro.export.docx"), true, to_docx))
}

fn protect_security_dialog(state: ProPdfUiState, panes: Panes) -> impl IntoElement {
    let close = move || state.close();
    let body = card(
        view()
            .w(px(620.0))
            .max_h(px(620.0))
            .p_4()
            .gap_3()
            .child(
                popup_scroll(security_panel_body(state.security, panes))
                    .max_h(px(520.0))
                    .w_full(),
            )
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.security.title"), close, body)
}

fn compress_pdf_dialog(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let close = move || state.close();

    let run_compress = move || {
        if state.compress_busy.get_untracked() {
            return;
        }
        let Some(path) = panes.active().tabs.shown_path() else {
            state.status.set(t!("pro_tools.hub.open_doc_hint"));
            return;
        };
        let profile = state.compress_profile.get_untracked();
        let suggested = derived_pdf_filename(&path, "compressed");
        let answer = file_dialog()
            .title(t!("pro.compress.save"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                let _ = state.status.try_set(t!("pro.security.same_file_refused"));
                return;
            }
            let _ = state.compress_busy.try_set(true);
            let _ = state.status.try_set(t!("pro_tools.hub.working"));
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<(usize, usize), String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let settings = CompressionSettings::from(profile);
                let rep = compress_pdf(&bytes, settings).map_err(|e| e.to_string())?;
                write_atomically(&dest_for_worker, &rep.bytes).map_err(|e| e.to_string())?;
                Ok((rep.stats.original_bytes, rep.stats.compressed_bytes))
            })
            .await;
            let _ = state.compress_busy.try_set(false);
            match res {
                Ok(Ok((before, after))) => {
                    let _ = state.status.try_set(t!(
                        "pro.compress.done",
                        before = before,
                        after = after
                    ));
                    workspaces.open_paths(vec![dest]);
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let compress_btn = button()
        .accessibility_label(t!("pro.compress.run"))
        .disabled(move || state.compress_busy.get())
        .busy(move || state.compress_busy.get())
        .style_when(move || state.compress_busy.get(), |s| s.opacity(0.45))
        .on_press(run_compress)
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || theme().primary)
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(move || t!("pro.compress.run"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        );

    let body = card(
        view()
            .w(px(520.0))
            .p_4()
            .gap_3()
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(
                segmented()
                    .child(segment_owned(
                        t!("pro.compress.screen"),
                        move || state.compress_profile.get() == CompressionProfile::Screen,
                        move || state.compress_profile.set(CompressionProfile::Screen),
                    ))
                    .child(segment_owned(
                        t!("pro.compress.ebook"),
                        move || state.compress_profile.get() == CompressionProfile::Ebook,
                        move || state.compress_profile.set(CompressionProfile::Ebook),
                    ))
                    .child(segment_owned(
                        t!("pro.compress.print"),
                        move || state.compress_profile.get() == CompressionProfile::Print,
                        move || state.compress_profile.set(CompressionProfile::Print),
                    )),
            )
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(compress_btn)
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );

    list_dialog(t!("pro.compress.title"), close, body)
}

fn bates_headers_dialog(
    state: ProPdfUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let close = move || state.close();

    let apply_bates = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let cfg = BatesConfig {
            prefix: state.bates_prefix.get_untracked(),
            suffix: String::new(),
            digits: 6,
            start_number: state
                .bates_start
                .get_untracked()
                .trim()
                .parse()
                .unwrap_or(1),
            position: BatesPosition::BottomRight,
            font_size_pt: 10.0,
            color_rgb: [0.0, 0.0, 0.0],
            margin_pt: 24.0,
            scope: PageApplyScope::All,
        };
        let bytes = std::fs::read(&path).unwrap_or_default();
        match apply_bates_to_pdf(&bytes, &cfg) {
            Ok(out) => {
                let answer = file_dialog()
                    .title(t!("pro.bates.save"))
                    .file_name("bates-stamped.pdf")
                    .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                    .save_file();
                spawn(async move {
                    if let Ok(Some(dest)) = answer.await
                        && write_atomically(&dest, &out.bytes).is_ok()
                    {
                        state.status.set(t!("pro.saved"));
                        workspaces.open_paths(vec![dest]);
                    }
                });
            }
            Err(err) => state.status.set(err.to_string()),
        }
    };

    let apply_hdr_wm = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let mut bytes = std::fs::read(&path).unwrap_or_default();
        let hdr_text = state.header_center.get_untracked();
        let wm_text = state.watermark_text.get_untracked();
        let ctx = TemplateContext {
            title: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            author: "Reader".to_owned(),
            filename: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            date: "2026".to_owned(),
            time: String::new(),
        };
        if !hdr_text.trim().is_empty()
            && let Ok(next) = apply_headers_footers(
                &bytes,
                &HeaderFooterSpec {
                    top_left: None,
                    top_center: Some(hdr_text),
                    top_right: None,
                    bottom_left: None,
                    bottom_center: None,
                    bottom_right: None,
                    font_size_pt: 9.0,
                    color_rgb: [0.2, 0.2, 0.2],
                    opacity: 1.0,
                    margin_pt: 24.0,
                    scope: PageApplyScope::All,
                },
                &ctx,
            )
        {
            bytes = next;
        }
        if !wm_text.trim().is_empty()
            && let Ok(next) = apply_watermark(
                &bytes,
                &WatermarkSpec {
                    content: WatermarkContent::Text {
                        text: wm_text,
                        font_size_pt: 44.0,
                        color_rgb: [0.5, 0.5, 0.5],
                    },
                    opacity: 0.25,
                    angle_deg: 45.0,
                    scale: 1.0,
                    layer: WatermarkLayer::Foreground,
                    scope: PageApplyScope::All,
                },
                &ctx,
            )
        {
            bytes = next;
        }
        let answer = file_dialog()
            .title(t!("pro.headers.save"))
            .file_name("stamped-overlays.pdf")
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, &bytes).is_ok()
            {
                state.status.set(t!("pro.saved"));
                workspaces.open_paths(vec![dest]);
            }
        });
    };

    let remove_overlays = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let bytes = std::fs::read(&path).unwrap_or_default();
        let mut clean = bytes;
        let mut any_ok = false;
        for layer in [HEADER_FOOTER_OCG, WATERMARK_OCG, BATES_OCG] {
            if let Ok(next) = remove_ocg_overlays(&clean, layer) {
                clean = next;
                any_ok = true;
            }
        }
        if any_ok {
            let answer = file_dialog()
                .title(t!("pro.headers.save"))
                .file_name("overlays-removed.pdf")
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                .save_file();
            spawn(async move {
                if let Ok(Some(dest)) = answer.await
                    && write_atomically(&dest, &clean).is_ok()
                {
                    state.status.set(t!("pro.saved"));
                    workspaces.open_paths(vec![dest]);
                }
            });
        }
    };

    let body = card(
        view()
            .w(px(540.0))
            .p_4()
            .gap_3()
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(labeled_field(
                move || state.bates_prefix.get(),
                move |v| state.bates_prefix.set(v),
                t!("pro.bates.prefix_placeholder"),
                t!("pro.bates.prefix"),
            ))
            .child(labeled_field(
                move || state.bates_start.get(),
                move |v| state.bates_start.set(v),
                t!("pro.bates.start_placeholder"),
                t!("pro.bates.start"),
            ))
            .child(labeled_field(
                move || state.header_center.get(),
                move |v| state.header_center.set(v),
                t!("pro.headers.placeholder"),
                t!("pro.headers.label"),
            ))
            .child(labeled_field(
                move || state.watermark_text.get(),
                move |v| state.watermark_text.set(v),
                t!("pro.watermark.placeholder"),
                t!("pro.watermark.label"),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(t!("pro.bates.apply"), true, apply_bates))
                    .child(pill_button(t!("pro.headers.apply"), false, apply_hdr_wm))
                    .child(pill_button(
                        t!("pro.headers.remove"),
                        false,
                        remove_overlays,
                    )),
            )
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.bates_hdr.title"), close, body)
}

fn preflight_cad_dialog(state: ProPdfUiState, panes: Panes, live: Live) -> impl IntoElement {
    let close = move || state.close();
    let body = card(
        view()
            .w(px(560.0))
            .p_4()
            .gap_3()
            .child(
                segmented()
                    .child(segment_owned(
                        t!("pro.cad.auto"),
                        move || state.cad_override.get() == CadEnhanceOverride::Auto,
                        move || state.cad_override.set(CadEnhanceOverride::Auto),
                    ))
                    .child(segment_owned(
                        t!("pro.cad.force_on"),
                        move || state.cad_override.get() == CadEnhanceOverride::ForceOn,
                        move || state.cad_override.set(CadEnhanceOverride::ForceOn),
                    ))
                    .child(segment_owned(
                        t!("pro.cad.force_off"),
                        move || state.cad_override.get() == CadEnhanceOverride::ForceOff,
                        move || state.cad_override.set(CadEnhanceOverride::ForceOff),
                    )),
            )
            .child(status_caption(move || {
                let active = state.is_cad_active(live);
                let bg = cad_background_from_live(live);
                let lw = cad_weights_from_live(live);
                let layer_count = state.cad_layer_names.with(Vec::len);
                format!(
                    "CAD active: {active} | BG: {bg:?} | Weights: {lw:?} | Layers: {layer_count}"
                )
            }))
            .child(
                text(move || state.preflight_report.get())
                    .p_2()
                    .rounded(px(6.0))
                    .bg(move || theme().muted)
                    .text_size(px(12.0)),
            )
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .child(pill_button(t!("pro.preflight.refresh"), false, move || {
                        if let Some(path) = panes.active().tabs.shown_path() {
                            refresh_preflight_and_cad(state, &path, panes.active().pages.current());
                        }
                    }))
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );
    list_dialog(t!("pro.preflight_cad.title"), close, body)
}

fn compare_extract_dialog(state: ProPdfUiState, panes: Panes) -> impl IntoElement {
    let close = move || state.close();

    let run_compare = move || {
        let Some(base_path) = panes.active().tabs.shown_path() else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.compare.pick"))
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .open_file();
        spawn(async move {
            let Ok(Some(other_path)) = answer.await else {
                return;
            };
            state
                .compare_other_path
                .with(|slot| *slot = Some(other_path.clone()));
            let Ok(bytes_a) = std::fs::read(&base_path) else {
                return;
            };
            let Ok(bytes_b) = std::fs::read(&other_path) else {
                return;
            };
            match compare_pdfs(&bytes_a, &bytes_b, Some(96.0)) {
                Ok(report) => {
                    let changed: usize = report
                        .text_diffs
                        .iter()
                        .filter(|p| !p.is_identical())
                        .count();
                    state.compare_summary.set(t!(
                        "pro.compare.summary",
                        pages = report.left_pages.max(report.right_pages),
                        changed = changed
                    ));
                    let html = export_compare_html(&report);
                    let out = std::env::temp_dir().join("ecclesiapdf-compare.html");
                    let _ = write_atomically(&out, html.as_bytes());
                    if let Ok(pdf_rep) = export_compare_pdf(&report) {
                        let out_pdf = std::env::temp_dir().join("ecclesiapdf-compare.pdf");
                        let _ = write_atomically(&out_pdf, &pdf_rep);
                    }
                }
                Err(err) => state.compare_summary.set(err.to_string()),
            }
        });
    };

    let export_first_table = move || {
        let tables = state.extracted_tables.with(|v| v.clone());
        let Some(tbl) = tables.first() else {
            return;
        };
        let csv = table_to_csv(tbl);
        let _md = table_to_markdown(tbl);
        let answer = file_dialog()
            .title(t!("pro.extract.save_csv"))
            .file_name("table-1.csv")
            .filter(FileFilter::new(t!("filter.csv"), ["csv"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, csv.as_bytes()).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    let export_first_figure = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let figs = state.extracted_figures.with(|v| v.clone());
        let Some(fig) = figs.first().cloned() else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.extract.save_png"))
            .file_name("figure-1.png")
            .filter(FileFilter::new("PNG", ["png"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && let Ok(doc) = ecclesia_mupdf::Document::open(&path)
                && let Ok(p) = doc.load_page(fig.page)
                && let Ok(list) = p.display_list(None)
                && let Ok(png) = render_figure_png(&list, fig.bounds, 150.0)
                && write_atomically(&dest, &png).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    let body = card(
        view()
            .w(px(580.0))
            .p_4()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(t!("pro.compare.pick"), true, run_compare))
                    .child(pill_button(
                        t!("pro.extract.save_csv"),
                        false,
                        export_first_table,
                    ))
                    .child(pill_button(
                        t!("pro.extract.save_png"),
                        false,
                        export_first_figure,
                    )),
            )
            .child(when(
                move || !state.compare_summary.get().is_empty(),
                move || status_caption(move || state.compare_summary.get()),
            ))
            .child(status_caption(move || {
                let _r = state.extract_rev.get();
                let tcount = state.extracted_tables.with(|v| v.len());
                let fcount = state.extracted_figures.with(|v| v.len());
                t!("pro.extract.counts", tables = tcount, figures = fcount)
            }))
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.compare_extract.title"), close, body)
}

fn default_ppu_string(unit: LengthUnit) -> String {
    match unit {
        LengthUnit::Points => "1.0".to_owned(),
        LengthUnit::Inches => "72.0".to_owned(),
        LengthUnit::Feet => "864.0".to_owned(),
        _ => format!("{:.4}", unit.points_per_unit_1_to_1()),
    }
}

fn build_measure_scale(unit: LengthUnit, ppu_raw: &str) -> ViewportScale {
    let ppu = ppu_raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or_else(|| unit.points_per_unit_1_to_1())
        .max(0.01);
    ViewportScale {
        viewport_rect: None,
        points_per_unit: ppu,
        unit,
        scale_label: "Custom".to_owned(),
        precision: 2,
    }
}

fn measure_points_for_segment(
    tool: MeasureTool,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> Vec<PagePoint> {
    let a = PagePoint { x: x1, y: y1 };
    let b = PagePoint { x: x2, y: y2 };
    match tool {
        MeasureTool::Distance | MeasureTool::Perimeter => vec![a, b],
        MeasureTool::Area => vec![a, PagePoint { x: x2, y: y1 }, b, PagePoint { x: x1, y: y2 }],
        MeasureTool::Angle => vec![PagePoint { x: x2, y: y1 }, a, b],
        _ => vec![a, b],
    }
}

fn format_segment_readout(
    tool: MeasureTool,
    scale: &ViewportScale,
    page: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> String {
    let pts = measure_points_for_segment(tool, x1, y1, x2, y2);
    let val = match tool {
        MeasureTool::Distance => measure_distance(pts[0], pts[1], scale),
        MeasureTool::Perimeter => measure_perimeter(&pts, scale),
        MeasureTool::Area => measure_area(&pts, scale),
        MeasureTool::Angle => measure_angle_deg(pts[0], pts[1], pts[2]),
        _ => 0.0,
    };
    let formatted = format_measurement(tool, val, scale);
    format!("p.{} | {formatted}", page + 1)
}

fn measure_dialog(state: ProPdfUiState, panes: Panes) -> impl IntoElement {
    let close = move || state.close();
    let measure_on_page = move || {
        state.measure_active.set(true);
        state.active_dialog.set(ProPdfDialog::None);
    };
    let select_unit = move |unit: LengthUnit| {
        state.measure_unit.set(unit);
        state.measure_pts_per_unit.set(default_ppu_string(unit));
        if state.measured_segment.get_untracked().is_some() {
            state.measure_last.set(String::new());
        }
    };
    let select_tool = move |tool: MeasureTool| {
        state.measure_tool.set(tool);
        if state.measured_segment.get_untracked().is_some() {
            state.measure_last.set(String::new());
        }
    };

    let stamp_measurement = move || {
        let Some((page, x1, y1, x2, y2)) = state.measured_segment.get_untracked() else {
            state.measure_last.set(
                "No measurement yet: click \"Measure on Page\" and drag on any page first."
                    .to_owned(),
            );
            return;
        };
        let unit = state.measure_unit.get_untracked();
        let tool = state.measure_tool.get_untracked();
        let ppu_raw = state.measure_pts_per_unit.get_untracked();
        let scale = build_measure_scale(unit, &ppu_raw);
        let pts = measure_points_for_segment(tool, x1, y1, x2, y2);
        let readout = format_segment_readout(tool, &scale, page, x1, y1, x2, y2);
        if let Some(annot) = to_annotation(page, tool, &pts, &scale, "Reader") {
            panes.active().editing.apply(&Operation {
                name: t!("pro.measure.stamp_op"),
                changes: vec![Change::CreateAnnotation(annot)],
            });
            state.measure_last.set(format!("Stamped: {readout}"));
        } else {
            state.measure_last.set(readout);
        }
    };

    let body = card(
        view()
            .w(px(520.0))
            .p_4()
            .gap_3()
            .child(status_caption(|| {
                "Drag on any page to measure distance".to_owned()
            }))
            .child(
                segmented()
                    .child(segment_owned(
                        t!("pro.measure.distance"),
                        move || state.measure_tool.get() == MeasureTool::Distance,
                        move || select_tool(MeasureTool::Distance),
                    ))
                    .child(segment_owned(
                        t!("pro.measure.perimeter"),
                        move || state.measure_tool.get() == MeasureTool::Perimeter,
                        move || select_tool(MeasureTool::Perimeter),
                    ))
                    .child(segment_owned(
                        t!("pro.measure.area"),
                        move || state.measure_tool.get() == MeasureTool::Area,
                        move || select_tool(MeasureTool::Area),
                    ))
                    .child(segment_owned(
                        t!("pro.measure.angle"),
                        move || state.measure_tool.get() == MeasureTool::Angle,
                        move || select_tool(MeasureTool::Angle),
                    )),
            )
            .child(
                segmented()
                    .child(segment_owned(
                        "mm".to_owned(),
                        move || state.measure_unit.get() == LengthUnit::Millimeters,
                        move || select_unit(LengthUnit::Millimeters),
                    ))
                    .child(segment_owned(
                        "cm".to_owned(),
                        move || state.measure_unit.get() == LengthUnit::Centimeters,
                        move || select_unit(LengthUnit::Centimeters),
                    ))
                    .child(segment_owned(
                        "m".to_owned(),
                        move || state.measure_unit.get() == LengthUnit::Meters,
                        move || select_unit(LengthUnit::Meters),
                    ))
                    .child(segment_owned(
                        "in".to_owned(),
                        move || state.measure_unit.get() == LengthUnit::Inches,
                        move || select_unit(LengthUnit::Inches),
                    ))
                    .child(segment_owned(
                        "ft".to_owned(),
                        move || state.measure_unit.get() == LengthUnit::Feet,
                        move || select_unit(LengthUnit::Feet),
                    )),
            )
            .child(labeled_field(
                move || state.measure_pts_per_unit.get(),
                move |v| state.measure_pts_per_unit.set(v),
                "2.8346".to_owned(),
                t!("pro.measure.scale_label"),
            ))
            .child(dynamic(move || {
                let notice = state.measure_last.get();
                let readout = if let Some((page, x1, y1, x2, y2)) = state.measured_segment.get() {
                    let tool = state.measure_tool.get();
                    let unit = state.measure_unit.get();
                    let ppu_raw = state.measure_pts_per_unit.get();
                    let scale = build_measure_scale(unit, &ppu_raw);
                    let live = format_segment_readout(tool, &scale, page, x1, y1, x2, y2);
                    if notice.starts_with("Stamped:") {
                        notice
                    } else {
                        live
                    }
                } else {
                    notice
                };
                if readout.is_empty() {
                    view()
                } else {
                    view()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(move || theme().muted)
                        .child(
                            text(readout)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().foreground),
                        )
                }
            }))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(pill_button("Measure on Page", false, measure_on_page))
                    .child(pill_button(
                        t!("pro.measure.stamp"),
                        true,
                        stamp_measurement,
                    ))
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );

    list_dialog(t!("pro.measure.title"), close, body)
}

fn screencast_dialog(state: ProPdfUiState) -> impl IntoElement {
    let close = move || state.close();

    let start_rec = move || {
        state.screencast_running.set(false);
        state.status.set(t!("screencast.encoder_unavailable"));
    };

    let finish_rec = move || {
        state.screencast_running.set(false);
        state.status.set(t!("screencast.encoder_unavailable"));
    };

    let body = card(
        view()
            .w(px(460.0))
            .p_4()
            .gap_3()
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(pill_button(t!("pro.screencast.start"), true, start_rec))
                    .child(pill_button(t!("pro.screencast.stop"), false, finish_rec)),
            )
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.screencast.title"), close, body)
}

fn grading_dialog(state: ProPdfUiState, panes: Panes, workspaces: Workspaces) -> impl IntoElement {
    let close = move || state.close();
    let tabs = segmented()
        .child(segment_owned(
            t!("pro.grading.tab_rubric"),
            move || state.grading_tab.get() == GradingTab::StampsAndRubric,
            move || state.grading_tab.set(GradingTab::StampsAndRubric),
        ))
        .child(segment_owned(
            t!("pro.grading.tab_comments"),
            move || state.grading_tab.get() == GradingTab::CommentBank,
            move || state.grading_tab.set(GradingTab::CommentBank),
        ))
        .child(segment_owned(
            t!("pro.grading.tab_batch"),
            move || state.grading_tab.get() == GradingTab::Batch,
            move || state.grading_tab.set(GradingTab::Batch),
        ))
        .child(segment_owned(
            t!("pro.grading.tab_worksheet"),
            move || state.grading_tab.get() == GradingTab::Worksheet,
            move || state.grading_tab.set(GradingTab::Worksheet),
        ));

    let body = card(
        view()
            .w(px(620.0))
            .max_h(px(590.0))
            .p_4()
            .gap_3()
            .child(tabs)
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(when(
                move || state.grading_tab.get() == GradingTab::StampsAndRubric,
                move || grading_stamps_rubric_view(state, panes),
            ))
            .child(when(
                move || state.grading_tab.get() == GradingTab::CommentBank,
                move || grading_comments_view(state, panes),
            ))
            .child(when(
                move || state.grading_tab.get() == GradingTab::Batch,
                move || grading_batch_view(state, workspaces),
            ))
            .child(when(
                move || state.grading_tab.get() == GradingTab::Worksheet,
                move || grading_worksheet_view(state, workspaces),
            ))
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );

    list_dialog(t!("pro.grading.title"), close, body)
}

fn grading_stamps_rubric_view(state: ProPdfUiState, panes: Panes) -> impl IntoElement {
    let stamp = move |kind: GradingStampKind| {
        let pane = panes.active();
        let page = pane.pages.current();
        if let Ok((ann, art)) =
            create_grading_stamp(page, PagePoint { x: 480.0, y: 120.0 }, &kind, "Instructor")
        {
            let changes = grading_stamp_changes(ann, art);
            pane.editing.apply(&Operation {
                name: t!("pro.grading.stamp_op"),
                changes,
            });
            state.status.set(t!("pro.grading.stamped"));
        }
    };

    let stamp_final_score = move || {
        let mut selected = BTreeMap::new();
        selected.insert("c1".to_owned(), 0usize);
        let summary = state.rubric.with(|r| recalculate_scores(r, &selected, &[]));
        let pane = panes.active();
        let bounds = PageRect {
            x0: 0.0,
            y0: 0.0,
            x1: 612.0,
            y1: 792.0,
        };
        if let Ok((ann, art)) = create_final_score_stamp(bounds, &summary, "Instructor") {
            let changes = grading_stamp_changes(ann, art);
            pane.editing.apply(&Operation {
                name: t!("pro.grading.final_score_op"),
                changes,
            });
            state.status.set(t!("pro.grading.stamped"));
        }
    };

    view()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(
                    nsh_base::button()
                        .accessibility_label("✓")
                        .on_press(move || stamp(GradingStampKind::Check))
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().secondary)
                        .items_center()
                        .justify_center()
                        .hover(|s| s.opacity(0.9))
                        .child(crate::shell::app_menu::check_mark(13.0, move || {
                            theme().foreground
                        })),
                )
                .child(pill_button("✗", false, move || {
                    stamp(GradingStampKind::Cross)
                }))
                .child(pill_button("?", false, move || {
                    stamp(GradingStampKind::Question)
                }))
                .child(pill_button("+1", false, move || {
                    stamp(GradingStampKind::ScoreDelta(1.0))
                }))
                .child(pill_button("-1", false, move || {
                    stamp(GradingStampKind::ScoreDelta(-1.0))
                }))
                .child(pill_button(
                    t!("pro.grading.stamp_score"),
                    true,
                    stamp_final_score,
                )),
        )
        .child(status_caption(move || {
            let _rev = state.rubric_rev.get();
            let mut selected = BTreeMap::new();
            selected.insert("c1".to_owned(), 0usize);
            let sum = state.rubric.with(|r| recalculate_scores(r, &selected, &[]));
            format!("Total: {:.1} / {:.1}", sum.total_points, sum.max_points)
        }))
}

fn grading_comments_view(state: ProPdfUiState, panes: Panes) -> impl IntoElement {
    let add_comment = move || {
        let txt = state.comment_draft.get_untracked();
        let sc = state.comment_shortcut.get_untracked();
        if txt.trim().is_empty() {
            return;
        }
        state.comment_bank.with(|bank| {
            bank.upsert(SavedComment {
                id: format!("c-{}", bank.len() + 1),
                shortcut: sc,
                title: txt.chars().take(24).collect(),
                body: txt.clone(),
                insert_kind: CommentInsertKind::StickyNote,
                usage_count: 0,
            });
            if let Ok(json) = bank.export_json() {
                let p = comment_bank_path();
                if let Some(par) = p.parent() {
                    let _ = std::fs::create_dir_all(par);
                }
                let _ = write_atomically(&p, json.as_bytes());
            }
        });
        state.comment_draft.set(String::new());
        state.rubric_rev.update(|r| *r = r.wrapping_add(1));
    };

    let insert_first = move || {
        let sc = state.comment_shortcut.get_untracked();
        let pane = panes.active();
        let page = pane.pages.current();
        let built = state.comment_bank.with(|bank| {
            bank.insert_by_shortcut(&sc, page, PagePoint { x: 100.0, y: 140.0 }, "Instructor")
        });
        if let Some(annot) = built {
            pane.editing.apply(&Operation {
                name: t!("pro.grading.comment_op"),
                changes: vec![Change::CreateAnnotation(annot)],
            });
            state.status.set(t!("pro.grading.stamped"));
        }
    };

    view()
        .gap_2()
        .child(labeled_field(
            move || state.comment_draft.get(),
            move |v| state.comment_draft.set(v),
            t!("pro.grading.comment_placeholder"),
            t!("pro.grading.comment_label"),
        ))
        .child(labeled_field(
            move || state.comment_shortcut.get(),
            move |v| state.comment_shortcut.set(v),
            "!1".to_owned(),
            t!("pro.grading.shortcut_label"),
        ))
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(pill_button(
                    t!("pro.grading.add_comment"),
                    false,
                    add_comment,
                ))
                .child(pill_button(
                    t!("pro.grading.insert_comment"),
                    true,
                    insert_first,
                )),
        )
}

fn grading_batch_view(state: ProPdfUiState, workspaces: Workspaces) -> impl IntoElement {
    let pick_folder = move || {
        let answer = file_dialog()
            .title(t!("pro.grading.pick_batch"))
            .open_folder();
        spawn(async move {
            let Ok(Some(dir)) = answer.await else {
                return;
            };
            let entries: Vec<PathBuf> = std::fs::read_dir(&dir)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok().map(|x| x.path()))
                .collect();
            let pdfs = discover_submission_pdfs(&entries);
            let subs: Vec<StudentSubmission> = pdfs
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let bytes = std::fs::read(p).ok()?;
                    let name = p.file_stem()?.to_string_lossy().into_owned();
                    Some(StudentSubmission {
                        student_id: format!("S{:03}", i + 1),
                        student_name: name,
                        source_path: p.clone(),
                        pdf_bytes: bytes,
                        rubric_levels: BTreeMap::new(),
                        annotations: Vec::new(),
                    })
                })
                .collect();
            let count = subs.len();
            let rubric = state.rubric.with(|r| r.clone());
            let batch = SubmissionBatch::new(rubric, subs);
            if let Some(cur) = batch.current() {
                workspaces.open_paths(vec![cur.source_path.clone()]);
            }
            state.batch.with(|slot| *slot = Some(batch));
            state
                .status
                .set(t!("pro.grading.batch_loaded", count = count));
            state.batch_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let next_sub = move || {
        state.batch.with(|opt| {
            if let Some(b) = opt
                && b.next_student().is_some()
                && let Some(sub) = b.current()
            {
                workspaces.open_paths(vec![sub.source_path.clone()]);
            }
        });
        state.batch_rev.update(|r| *r = r.wrapping_add(1));
    };

    let export_csv = move || {
        let Some(export) = state
            .batch
            .with(|opt| opt.as_ref().map(SubmissionBatch::export_graded))
        else {
            return;
        };
        let answer = file_dialog()
            .title(t!("pro.grading.export_csv"))
            .file_name("grades.csv")
            .filter(FileFilter::new(t!("filter.csv"), ["csv"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, export.csv.as_bytes()).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(pill_button(t!("pro.grading.pick_batch"), true, pick_folder))
        .child(pill_button(t!("pro.grading.next_student"), false, next_sub))
        .child(pill_button(t!("pro.grading.export_csv"), false, export_csv))
}

fn grading_worksheet_view(state: ProPdfUiState, workspaces: Workspaces) -> impl IntoElement {
    let build_and_save = move |student_copy: bool| {
        let _title = state.worksheet_title.get_untracked();
        let a = state.worksheet_answer.get_untracked();
        let fields = vec![WorksheetFieldSpec {
            name: "q1".to_owned(),
            page: 0,
            rect: PageRect {
                x0: 72.0,
                y0: 560.0,
                x1: 540.0,
                y1: 620.0,
            },
            kind: WorksheetFieldKind::Text {
                default_value: String::new(),
                multiline: TextMultilineMode::MultiLine,
            },
        }];
        let keys = vec![AnswerKeyItem {
            page: 0,
            position: PagePoint { x: 72.0, y: 540.0 },
            answer_text: a,
        }];
        let base_pdf = minimal_blank_pdf_bytes();
        match build_worksheet_pdf(&base_pdf, &fields, &keys) {
            Ok(teacher_pdf) => {
                let bytes = if student_copy {
                    export_student_copy(&teacher_pdf).unwrap_or(teacher_pdf)
                } else {
                    teacher_pdf
                };
                let answer = file_dialog()
                    .title(t!("pro.grading.save_worksheet"))
                    .file_name(if student_copy {
                        "worksheet-student.pdf"
                    } else {
                        "worksheet-key.pdf"
                    })
                    .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
                    .save_file();
                spawn(async move {
                    if let Ok(Some(dest)) = answer.await
                        && write_atomically(&dest, &bytes).is_ok()
                    {
                        state.status.set(t!("pro.saved"));
                        workspaces.open_paths(vec![dest]);
                    }
                });
            }
            Err(err) => state.status.set(err.to_string()),
        }
    };

    view()
        .gap_2()
        .child(labeled_field(
            move || state.worksheet_title.get(),
            move |v| state.worksheet_title.set(v),
            t!("pro.grading.ws_title_placeholder"),
            t!("pro.grading.ws_title"),
        ))
        .child(labeled_field(
            move || state.worksheet_answer.get(),
            move |v| state.worksheet_answer.set(v),
            t!("pro.grading.ws_answer_placeholder"),
            t!("pro.grading.ws_answer"),
        ))
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(pill_button(
                    t!("pro.grading.export_teacher"),
                    false,
                    move || build_and_save(false),
                ))
                .child(pill_button(
                    t!("pro.grading.export_student"),
                    true,
                    move || build_and_save(true),
                )),
        )
}

fn outline_action_dialog(state: ProPdfUiState) -> impl IntoElement {
    let close = move || state.close();
    let inspect = move || {
        let raw = state.outline_uri_input.get_untracked();
        match OutlineAction::parse(raw.trim()) {
            Ok(parsed) => {
                let canonical = parsed.to_link_uri();
                let summary = match &parsed {
                    OutlineAction::InternalPage { page } => {
                        format!("GoTo p.{} ({canonical})", page + 1)
                    }
                    OutlineAction::RemoteGoto { file, page, .. } => {
                        format!(
                            "GoToR {} p.{} ({canonical})",
                            file.display(),
                            page.unwrap_or(0) + 1
                        )
                    }
                    OutlineAction::Launch { target, trust, .. } => {
                        format!("Launch {} ({trust:?})", target.display())
                    }
                    OutlineAction::Named(NamedAction::Custom(s)) => format!("Named({s})"),
                    OutlineAction::Named(n) => format!("Named({n:?})"),
                    OutlineAction::Uri { url, map_mode } => {
                        format!("URI {url} ({map_mode:?})")
                    }
                    _ => format!("{parsed:?}"),
                };
                state.outline_uri_preview.set(summary);
            }
            Err(err) => state.outline_uri_preview.set(err.to_string()),
        }
    };
    let preset = move |action: OutlineAction| {
        let uri = action.to_link_uri();
        state.outline_uri_input.set(uri);
        inspect();
    };

    let body = card(
        view()
            .w(px(520.0))
            .p_4()
            .gap_3()
            .child(labeled_field(
                move || state.outline_uri_input.get(),
                move |v| state.outline_uri_input.set(v),
                "#page=1".to_owned(),
                t!("pro.outline_action.uri_label"),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("NextPage", false, move || {
                        preset(OutlineAction::Named(NamedAction::NextPage))
                    }))
                    .child(pill_button("GoToR", false, move || {
                        preset(OutlineAction::RemoteGoto {
                            file: PathBuf::from("companion.pdf"),
                            page: Some(0),
                            named_dest: None,
                            window: WindowOpenMode::NewWindow,
                        })
                    }))
                    .child(pill_button("Launch", false, move || {
                        preset(OutlineAction::Launch {
                            target: PathBuf::from("notes.txt"),
                            parameters: None,
                            window: WindowOpenMode::NewWindow,
                            trust: LaunchTrust::RequireConfirmation,
                        })
                    }))
                    .child(pill_button("URI", false, move || {
                        preset(OutlineAction::Uri {
                            url: "https://example.org".to_owned(),
                            map_mode: UriMapMode::Plain,
                        })
                    })),
            )
            .child(when(
                move || !state.outline_uri_preview.get().is_empty(),
                move || status_caption(move || state.outline_uri_preview.get()),
            ))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(pill_button(t!("pro.outline_action.inspect"), true, inspect))
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );
    list_dialog(t!("pro.outline_action.title"), close, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mark(page: usize, x0: f32, text: Option<&str>) -> RedactionMark {
        RedactionMark {
            id: format!("m-{page}-{x0}"),
            page,
            rect: PageRect {
                x0,
                y0: 100.0,
                x1: x0 + 60.0,
                y1: 112.0,
            },
            expected_removed_text: text.map(str::to_owned),
            fill_color: [0.0, 0.0, 0.0],
        }
    }

    #[test]
    fn merge_dedup_redaction_marks_skips_spatial_duplicates() {
        let mut existing = vec![sample_mark(0, 72.0, Some("123-45-6789"))];
        let incoming = vec![
            sample_mark(0, 72.2, Some("123-45-6789")),
            sample_mark(1, 72.0, Some("123-45-6789")),
            sample_mark(0, 200.0, Some("alice@example.org")),
        ];
        let added = merge_dedup_redaction_marks(&mut existing, incoming);
        assert_eq!(added, 2);
        assert_eq!(existing.len(), 3);
    }

    #[test]
    fn build_mark_verification_patterns_collects_all_unique_non_empty_mark_texts() {
        let marks = vec![
            sample_mark(0, 72.0, Some("123-45-6789")),
            sample_mark(1, 72.0, Some("123-45-6789")),
            sample_mark(1, 140.0, Some("alice@example.org")),
            sample_mark(2, 72.0, Some("   ")),
            sample_mark(2, 140.0, None),
        ];
        let patterns = build_mark_verification_patterns(&marks);
        assert_eq!(
            patterns,
            vec![
                RedactionPattern::Literal {
                    text: "123-45-6789".to_owned(),
                    case: PatternCase::Insensitive,
                },
                RedactionPattern::Literal {
                    text: "alice@example.org".to_owned(),
                    case: PatternCase::Insensitive,
                },
            ]
        );
    }

    #[test]
    fn classify_redaction_verification_distinguishes_clean_scanned_and_leaks() {
        let leaked = RedactionVerification {
            pages_checked: 2,
            targets_checked: 1,
            remaining_hits: vec![
                VerificationHit {
                    location: "page:0".to_owned(),
                    matched: "123-45-6789".to_owned(),
                },
                VerificationHit {
                    location: "outline:obj 7".to_owned(),
                    matched: "123-45-6789".to_owned(),
                },
                VerificationHit {
                    location: "page:0".to_owned(),
                    matched: "123-45-6789".to_owned(),
                },
            ],
            scanned_pages_without_text: vec![1],
        };
        assert_eq!(
            classify_redaction_verification(&leaked),
            RedactionApplyOutcome::VerificationFailed {
                hit_count: 3,
                locations: "page 1, outline:obj 7".to_owned(),
            }
        );

        let scanned_only = RedactionVerification {
            pages_checked: 3,
            targets_checked: 2,
            remaining_hits: Vec::new(),
            scanned_pages_without_text: vec![1, 2],
        };
        assert_eq!(
            classify_redaction_verification(&scanned_only),
            RedactionApplyOutcome::CleanWithScannedPages {
                scanned_pages: vec![1, 2],
            }
        );
        assert_eq!(format_page_number_list(&[1, 2]), "2, 3");

        let clean = RedactionVerification {
            pages_checked: 2,
            targets_checked: 2,
            remaining_hits: Vec::new(),
            scanned_pages_without_text: Vec::new(),
        };
        assert_eq!(
            classify_redaction_verification(&clean),
            RedactionApplyOutcome::VerifiedClean
        );

        let empty = RedactionVerification {
            pages_checked: 2,
            targets_checked: 0,
            remaining_hits: Vec::new(),
            scanned_pages_without_text: Vec::new(),
        };
        assert_eq!(
            classify_redaction_verification(&empty),
            RedactionApplyOutcome::NoVerificationTargets
        );
    }
}
