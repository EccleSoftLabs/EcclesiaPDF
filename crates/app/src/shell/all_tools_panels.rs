//! Interactive tool workspace panels for all 30 EcclesiaPDF Pro Tools (`[1..=30]`).
//!
//! Wires every single tool directly to the real Rust backends in `ecclesia-core` and
//! `ecclesia-features` plus existing full workspaces (`Page Organizer`, `Forms & Signatures`,
//! `Annotate`, `Measure`), running all heavy PDF operations asynchronously off-thread via
//! [`blocking`] inside [`spawn`] and saving outputs atomically.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ecclesia_core::bates::{
    BatesConfig, BatesPosition, apply_batch_bates, apply_bates_to_pdf, remove_bates,
};
use ecclesia_core::compress::{
    AdvancedOptimizeOptions, CompressionProfile, audit_space_usage, optimize_pdf_advanced,
};
use ecclesia_core::create_pdf::{
    BlankPdfSpec, PageOrientation, PagePattern, create_blank_pdf, create_pdf_from_files,
    create_pdf_from_html, create_pdf_from_text,
};
use ecclesia_core::ebook_pdf::{convert_ebook_to_pdf_file, is_convertible_ebook_or_markup_ext};
use ecclesia_core::export_doc::{
    DocumentExportOptions, ExportPageRange, PageBreakMarkers, PdfPaperSize, RasterExportOptions,
    RasterFormat, pdf_to_docx, pdf_to_html, pdf_to_images, pdf_to_markdown, pdf_to_plain_text,
    pdf_to_pptx, pdf_to_rtf, pdf_to_xlsx,
};
use ecclesia_core::headers::{
    BackgroundContent, BackgroundSpec, HEADER_FOOTER_OCG, HeaderFooterShrinkMode, HeaderFooterSpec,
    TemplateContext, WATERMARK_OCG, WatermarkContent, WatermarkLayer, WatermarkSpec,
    apply_background, apply_headers_footers_with_shrink, apply_watermark, remove_background,
    remove_ocg_overlays,
};
use ecclesia_core::page_ops::{
    PageApplyScope, PageBoxKind, auto_crop_to_content, crop_margins, read_page_boxes,
    replace_pages, scale_pages_to_size, set_page_boxes, split_pdf_by_max_bytes,
};
use ecclesia_core::portfolio::{
    PortfolioEntry, StagedCombineSource, combine_staged_files, create_pdf_portfolio,
    extract_portfolio_item, list_portfolio_items, remove_portfolio_item,
};
use ecclesia_core::print_prod::{
    PdfStandard, PrinterMarksSpec, add_printer_marks, convert_to_standard, fix_hairlines,
    inspect_separations, preflight_page, read_output_intents,
};
use ecclesia_core::pro_tools::{
    ArticleBead, LinkTarget, add_attachment, add_link_annotation, auto_detect_url_links,
    create_article_thread, delete_article_thread, delete_link_annotation, extract_attachment,
    list_article_threads, list_attachments, list_page_links, remove_attachment,
};
use ecclesia_features::accessibility::{
    AccessibilityFixSpec, apply_accessibility_fixes, export_accessibility_report_html,
    extract_reading_order, list_figure_alt_texts, run_accessibility_check,
};
use ecclesia_features::cert_sign::{
    ESignEnvelope, ESignFieldKind, ESignFieldSlot, ESignRecipient, ESignRecipientStatus,
    SelfSignedIdSpec, create_esign_envelope, create_self_signed_digital_id, inspect_pkcs12_summary,
    list_saved_digital_ids, verify_esign_envelope,
};
use ecclesia_features::compare_pro::{
    CompareFilter, InkPlateToggle, compare_pdfs_pro, preview_pdf_page_separations,
};
use ecclesia_features::customize_tools::{
    ActionPipeline, CustomToolSet, CustomToolStore, DocumentJsTrigger, JsIssueSeverity,
    build_pdf_catalog_index, delete_document_script, inspect_pdf_catalog_index,
    list_document_scripts, run_action_pipeline, search_pdf_catalog_index,
    set_document_trigger_action, strip_all_document_scripts, upsert_document_script,
    validate_pdf_js_snippet,
};
use ecclesia_features::djvu_convert::{
    DjvuConvertError, DjvuConvertOptions, DjvuConvertProgress, DjvuConvertReport, DjvuOcrMode,
    DjvuOutputFormat, DjvuPdfPreset, EpubLayout, convert_djvu_batch, convert_djvu_file,
};
use ecclesia_features::form_builder::{
    FillSignStamp, FormFieldDraft, FormFieldKindDraft, PlacedFillSignMark, apply_fill_sign_marks,
    auto_detect_form_fields, merge_form_pdfs_to_csv, reorder_tab_order, write_prepared_form_fields,
};
use ecclesia_features::measure::{LengthUnit, MeasureTool, ortho_constrain};
use ecclesia_features::modes::Mode;
use ecclesia_features::ocr::{
    DEFAULT_TESSERACT_ZIP_URL, TesseractStatus, WindowsOcrEngine, discover_tesseract,
    download_portable_tesseract, download_tessdata_language, resolve_tesseract_in_path,
};
use ecclesia_features::pro_edit::{
    ImageTransformOp, TextStyleOverride, apply_text_block_edit, inspect_editable_page,
    transform_embedded_image,
};
use ecclesia_features::redact_pro::{
    RedactPreset, RedactionStyle, SanitizeSelection, apply_styled_redactions,
    inspect_hidden_information, sanitize_selected, scan_redaction_candidates,
};
use ecclesia_features::scan_ocr::{
    BatchOcrJob, OcrMode, OcrReviewSession, ScanEnhanceOptions, enhance_scanned_pdf,
};
use ecclesia_mupdf::{PagePoint, PageRect};
use nsh_base::{button, theme};
use nsh_core::element::AdaptiveColor;
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use super::ai_ui::{labeled_field, pill_button, status_caption};
use super::all_tools_ui::{
    AllToolsUiState, ConverterSourceMode, CreateSourceKind, DjvuMaskChoice, EbookPaperChoice,
    ExportFormatChoice, FillSignMarkChoice, FormFieldKindChoice, PRO_TOOLS_PINNED_KEY,
    PageBoxTarget, PdfStandardChoice, RedactPresetChoice, ScalePaperChoice, SpaceAuditRow,
    StagedCombineFile, build_djvu_convert_options, build_ebook_pdf_options, pinned_tools,
    serialize_pinned_slugs, suggest_converter_mode_for_path,
};
use super::page_organizer_ui::parse_page_range;
use super::security_ui::{
    derived_pdf_filename, masked_password_field, paths_refer_to_same_file, security_panel_body,
};
use crate::annotate::phase5::{
    OCR_TESSERACT_PATH_KEY, configured_tesseract_path, current_tesseract_status,
    format_tesseract_status, managed_tesseract_dir,
};
use crate::commands::CommandId;
use crate::panes::Panes;
use crate::pro_tool_icons::{ProToolIconPack, ProToolId};
use crate::settings::{self, Live, write_atomically};
use crate::settings_window::{segment_owned, segmented};
use crate::workspaces::Workspaces;

/// Dispatches the interactive workspace panel for `tool` (`[1..=34]`).
pub(crate) fn render_tool_panel(
    state: AllToolsUiState,
    tool: ProToolId,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
    run: impl Fn(CommandId) + Copy + 'static,
) -> AnyElement {
    match tool {
        ProToolId::CreatePdf => panel_01_create_pdf(state, workspaces).into_element(),
        ProToolId::ExportPdf => panel_02_export_pdf(state, panes, workspaces, live).into_element(),
        ProToolId::CombineFiles => panel_03_combine_files(state, panes, workspaces).into_element(),
        ProToolId::PdfPortfolio => panel_04_pdf_portfolio(state, panes, workspaces).into_element(),
        ProToolId::EditPdf => panel_05_edit_pdf(state, panes, workspaces).into_element(),
        ProToolId::EditLinks => panel_06_edit_links(state, panes, workspaces).into_element(),
        ProToolId::CropBoxes => panel_07_crop_boxes(state, panes, workspaces).into_element(),
        ProToolId::HeaderFooter => panel_08_header_footer(state, panes, workspaces).into_element(),
        ProToolId::Watermark => panel_09_watermark(state, panes, workspaces).into_element(),
        ProToolId::Background => panel_10_background(state, panes, workspaces).into_element(),
        ProToolId::BatesNumbering => panel_11_bates(state, panes, workspaces).into_element(),
        ProToolId::Attachments => {
            panel_12_attachments(state, panes, workspaces, run).into_element()
        }
        ProToolId::ArticleThreads => {
            panel_13_article_threads(state, panes, workspaces).into_element()
        }
        ProToolId::OrganizePages => {
            panel_14_organize_pages(state, panes, workspaces, run).into_element()
        }
        ProToolId::EnhanceScans => panel_15_enhance_scans(state, panes, workspaces).into_element(),
        ProToolId::RecognizeText => {
            panel_16_recognize_text(state, panes, workspaces, live, run).into_element()
        }
        ProToolId::FillSign => panel_17_fill_sign(state, panes, workspaces, run).into_element(),
        ProToolId::PrepareForm => {
            panel_18_prepare_form(state, panes, workspaces, run).into_element()
        }
        ProToolId::FormData => panel_19_form_data(state, panes, run).into_element(),
        ProToolId::Certificates => panel_20_certificates(state, panes, run).into_element(),
        ProToolId::RequestEsign => panel_21_request_esign(state, panes).into_element(),
        ProToolId::ProtectPdf => panel_22_protect_pdf(state, panes).into_element(),
        ProToolId::RedactPdf => panel_23_redact_pdf(state, panes, workspaces).into_element(),
        ProToolId::OptimizePdf => panel_24_optimize_pdf(state, panes, workspaces).into_element(),
        ProToolId::PdfStandards => panel_25_pdf_standards(state, panes, workspaces).into_element(),
        ProToolId::CommentMarkup => panel_26_comment_markup(state, run).into_element(),
        ProToolId::CompareFiles => panel_27_compare_files(state, panes, workspaces).into_element(),
        ProToolId::MeasureTool => panel_28_measure_tool(state, run).into_element(),
        ProToolId::PrintProduction => {
            panel_29_print_production(state, panes, workspaces).into_element()
        }
        ProToolId::Accessibility => panel_30_accessibility(state, panes, workspaces).into_element(),
        ProToolId::CreateCustomTool => panel_31_custom_tool(state, live).into_element(),
        ProToolId::ActionWizard => panel_32_action_wizard(state, panes, workspaces).into_element(),
        ProToolId::IndexCatalog => panel_33_index(state, panes, workspaces).into_element(),
        ProToolId::JavaScriptTools => panel_34_javascript(state, panes, workspaces).into_element(),
    }
}

/// Shared card surface wrapping sections inside a tool workspace.
fn section_card(title: &str, body: impl IntoElement) -> View {
    view()
        .w_full()
        .p_4()
        .gap_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .child(
            text(title.to_owned())
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
        .child(body)
}

/// Compact toggle chip for boolean flags inside tool panels.
fn toggle_chip(label: &str, active: Signal<bool>) -> impl IntoElement {
    let text_str = label.to_owned();
    let a11y = text_str.clone();
    button()
        .accessibility_label(a11y)
        .on_press(move || active.update(|v| *v = !*v))
        .h(px(28.0))
        .px_2p5()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if active.get() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if active.get() {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .hover(|s| s.opacity(0.9))
        .child(
            text(text_str)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if active.get() {
                        theme().primary_foreground
                    } else {
                        theme().secondary_foreground
                    }
                }),
        )
}

/// Output readout box for inspection reports and summaries.
fn report_box(content: impl Fn() -> String + 'static) -> impl IntoElement {
    view()
        .w_full()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            text(content)
                .text_size(px(12.0))
                .text_color(move || theme().foreground),
        )
}

/// Returns the active tab's PDF path or displays a helpful error banner.
fn active_pdf_or_err(state: AllToolsUiState, panes: Panes) -> Option<PathBuf> {
    if let Some(path) = panes.active().tabs.shown_path() {
        Some(path)
    } else {
        state.set_err(t!("pro_tools.hub.open_doc_hint"));
        None
    }
}

/// Prompts for a PDF save path, runs `producer` off-thread, writes atomically, and opens it.
fn save_generated_pdf(
    state: AllToolsUiState,
    workspaces: Workspaces,
    dialog_title: &'static str,
    suggested_name: &'static str,
    producer: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
    success_label: &'static str,
) {
    let dialog = SaveDialog::new()
        .title(dialog_title)
        .file_name(suggested_name)
        .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
    let answer = pick_save_path(dialog);
    spawn(async move {
        let Ok(Some(dest)) = answer.await else {
            return;
        };
        state.set_working();
        match blocking(producer).await {
            Ok(Ok(bytes)) => match write_atomically(&dest, &bytes) {
                Ok(()) => {
                    state.set_ok(format!("{success_label}: {}", dest.display()));
                    workspaces.open_paths(vec![dest]);
                }
                Err(err) => state.set_err(err.to_string()),
            },
            Ok(Err(err)) => state.set_err(err),
            Err(err) => state.set_err(err.to_string()),
        }
    });
}

/// Prompts for a PDF save path and passes `dest` directly to a backend writer returning a summary.
fn save_pdf_via_writer(
    state: AllToolsUiState,
    workspaces: Workspaces,
    dialog_title: &'static str,
    suggested_name: impl Into<String>,
    writer: impl FnOnce(PathBuf) -> Result<String, String> + Send + 'static,
) {
    let dialog = SaveDialog::new()
        .title(dialog_title)
        .file_name(suggested_name.into())
        .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
    let answer = pick_save_path(dialog);
    spawn(async move {
        let Ok(Some(dest)) = answer.await else {
            return;
        };
        state.set_working();
        let dest_open = dest.clone();
        match blocking(move || writer(dest)).await {
            Ok(Ok(summary)) => {
                state.set_ok(summary);
                workspaces.open_paths(vec![dest_open]);
            }
            Ok(Err(err)) => state.set_err(err),
            Err(err) => state.set_err(err.to_string()),
        }
    });
}

fn digital_id_store_dir() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-certs"))
        .join("digital_ids")
}

// =============================================================================
// Category A: Create & Convert (Tools 1..=4)
// =============================================================================

fn panel_01_create_pdf(state: AllToolsUiState, workspaces: Workspaces) -> impl IntoElement {
    let create_action = move || match state.create_mode.get_untracked() {
        CreateSourceKind::Blank => {
            let page_count = state
                .create_pages
                .get_untracked()
                .trim()
                .parse::<usize>()
                .unwrap_or(1)
                .clamp(1, 500);
            let spec = BlankPdfSpec {
                paper: PdfPaperSize::Letter,
                orientation: PageOrientation::Portrait,
                page_count,
                background_rgb: [1.0, 1.0, 1.0],
                pattern: PagePattern::Plain,
            };
            save_generated_pdf(
                state,
                workspaces,
                "Save Blank PDF",
                "blank.pdf",
                move || create_blank_pdf(spec).map_err(|e| e.to_string()),
                "Created blank PDF",
            );
        }
        CreateSourceKind::TextOrMarkdown => {
            let title = state.create_title.get_untracked();
            let body = state.create_body.get_untracked();
            save_generated_pdf(
                state,
                workspaces,
                "Save Created PDF",
                "document.pdf",
                move || {
                    if body.trim_start().starts_with('<') {
                        create_pdf_from_html(&body, PdfPaperSize::A4).map_err(|e| e.to_string())
                    } else {
                        create_pdf_from_text(&title, &body, PdfPaperSize::A4)
                            .map_err(|e| e.to_string())
                    }
                },
                "Created PDF from text/HTML",
            );
        }
        CreateSourceKind::Clipboard => {
            let clip_fut = clipboard_text();
            let title = state.create_title.get_untracked();
            spawn(async move {
                let clip = clip_fut.await;
                if clip.trim().is_empty() {
                    state.set_err("Clipboard is empty. Copy text first, then try again.");
                    return;
                }
                save_generated_pdf(
                    state,
                    workspaces,
                    "Save Clipboard PDF",
                    "clipboard.pdf",
                    move || {
                        create_pdf_from_text(&title, &clip, PdfPaperSize::A4)
                            .map_err(|e| e.to_string())
                    },
                    "Created PDF from clipboard",
                );
            });
        }
        CreateSourceKind::Images => {
            let dialog = OpenDialog::files()
                .title(
                    "Select Files (PDF, DjVu, Ebooks, Images, Markdown, HTML, Text) to Create PDF",
                )
                .multiple(true)
                .filter(FileFilter::new(
                    "Supported Documents, Ebooks, DjVu & Images",
                    [
                        "pdf", "png", "jpg", "jpeg", "bmp", "webp", "djvu", "djv", "epub", "mobi",
                        "prc", "fb2", "xps", "oxps", "cbz", "svg", "md", "html", "htm", "txt",
                    ],
                ));
            let pick = pick_paths(dialog);
            spawn(async move {
                let Ok(Some(paths)) = pick.await else {
                    return;
                };
                if paths.is_empty() {
                    return;
                }
                save_generated_pdf(
                    state,
                    workspaces,
                    "Save Created Multi-File PDF",
                    "created-from-files.pdf",
                    move || create_pdf_from_mixed_paths(&paths),
                    "Created PDF from files",
                );
            });
        }
    };

    let mode_bar = segmented()
        .child(segment_owned(
            "Blank Pages".to_owned(),
            move || state.create_mode.get() == CreateSourceKind::Blank,
            move || state.create_mode.set(CreateSourceKind::Blank),
        ))
        .child(segment_owned(
            "Text / MD / HTML".to_owned(),
            move || state.create_mode.get() == CreateSourceKind::TextOrMarkdown,
            move || state.create_mode.set(CreateSourceKind::TextOrMarkdown),
        ))
        .child(segment_owned(
            "Clipboard".to_owned(),
            move || state.create_mode.get() == CreateSourceKind::Clipboard,
            move || state.create_mode.set(CreateSourceKind::Clipboard),
        ))
        .child(segment_owned(
            "Multi-File / Images".to_owned(),
            move || state.create_mode.get() == CreateSourceKind::Images,
            move || state.create_mode.set(CreateSourceKind::Images),
        ));

    section_card(
        "Create a New PDF Document",
        view()
            .gap_3()
            .child(mode_bar)
            .child(when(
                move || state.create_mode.get() == CreateSourceKind::Blank,
                move || {
                    labeled_field(
                        move || state.create_pages.get(),
                        move |v| state.create_pages.set(v),
                        "1".to_owned(),
                        "Page count (1-500)".to_owned(),
                    )
                },
            ))
            .child(when(
                move || state.create_mode.get() == CreateSourceKind::TextOrMarkdown,
                move || {
                    view()
                        .gap_2()
                        .child(labeled_field(
                            move || state.create_title.get(),
                            move |v| state.create_title.set(v),
                            "Document title".to_owned(),
                            "Document Title".to_owned(),
                        ))
                        .child(labeled_field(
                            move || state.create_body.get(),
                            move |v| state.create_body.set(v),
                            "Plain text, Markdown, or <html>...".to_owned(),
                            "Source Text / Markdown / HTML".to_owned(),
                        ))
                },
            ))
            .child(view().flex_row().gap_2().child(pill_button(
                "Create PDF...",
                true,
                create_action,
            ))),
    )
}

/// Monotonic counter for unique temporary staging folders when merging DjVu files in Tool 1.
static DJVU_MERGE_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// RAII drop guard removing a temporary staging directory on scope exit or unwind.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_djvu_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("djvu") || ext.eq_ignore_ascii_case("djv"))
}

fn is_ebook_converter_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_convertible_ebook_or_markup_ext)
}

fn allocate_unique_pdf_output(
    out_dir: &Path,
    input_path: &Path,
    used: &mut HashSet<String>,
) -> PathBuf {
    let base_stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("document");
    let mut suffix = 1usize;
    loop {
        let candidate = if suffix == 1 {
            format!("{base_stem}.pdf")
        } else {
            format!("{base_stem}-{suffix}.pdf")
        };
        if used.insert(candidate.to_ascii_lowercase()) {
            return out_dir.join(candidate);
        }
        suffix += 1;
    }
}

fn create_pdf_from_mixed_paths(paths: &[PathBuf]) -> Result<Vec<u8>, String> {
    let temp_guard = if paths.iter().any(|p| is_djvu_path(p)) {
        let seq = DJVU_MERGE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ecclesia-djvu-merge-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Some(TempDirGuard(dir))
    } else {
        None
    };

    let mut resolved = Vec::with_capacity(paths.len());
    let mut used_stems = HashSet::new();
    for path in paths {
        if is_djvu_path(path)
            && let Some(guard) = temp_guard.as_ref()
        {
            let tmp_pdf = allocate_unique_pdf_output(&guard.0, path, &mut used_stems);
            let opts = DjvuConvertOptions::default();
            convert_djvu_file(path, &tmp_pdf, &opts, None, None)
                .map_err(|e| format!("Failed to convert {}: {e}", path.display()))?;
            resolved.push(tmp_pdf);
        } else {
            resolved.push(path.clone());
        }
    }

    create_pdf_from_files(&resolved, PdfPaperSize::A4).map_err(|e| e.to_string())
}

fn format_human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_size_delta(input_bytes: u64, output_bytes: u64) -> String {
    let in_str = format_human_bytes(input_bytes);
    let out_str = format_human_bytes(output_bytes);
    if input_bytes == 0 {
        return format!("{in_str} -> {out_str}");
    }
    let diff = (output_bytes as f64 - input_bytes as f64) / (input_bytes as f64) * 100.0;
    if diff <= -0.05 {
        format!("{in_str} -> {out_str} ({:.1}% smaller)", -diff)
    } else if diff >= 0.05 {
        format!("{in_str} -> {out_str} (+{diff:.1}%)")
    } else {
        format!("{in_str} -> {out_str} (same size)")
    }
}

fn format_elapsed_ms(elapsed_ms: u64) -> String {
    if elapsed_ms >= 1000 {
        format!("{:.1}s", elapsed_ms as f64 / 1000.0)
    } else {
        format!("{elapsed_ms} ms")
    }
}

#[derive(Clone)]
struct DjvuProgressSnapshot {
    batch_pos: Option<(usize, usize)>,
    progress: DjvuConvertProgress,
}

type SharedDjvuProgress = Arc<Mutex<Option<DjvuProgressSnapshot>>>;

fn format_djvu_progress_line(snapshot: &DjvuProgressSnapshot) -> String {
    let prog = &snapshot.progress;
    let page_part = if prog.total_pages > 0 {
        format!(
            "Page {} / {} ({})",
            prog.current_page, prog.total_pages, prog.stage
        )
    } else {
        prog.stage.clone()
    };
    if let Some((file_idx, total_files)) = snapshot.batch_pos {
        format!("File {} / {} - {page_part}", file_idx + 1, total_files)
    } else {
        page_part
    }
}

fn format_djvu_single_summary(report: &DjvuConvertReport) -> String {
    let size_part = format_size_delta(report.input_bytes, report.output_bytes);
    let elapsed = format_elapsed_ms(report.elapsed_ms);
    format!(
        "Converted {} page(s) to {} (MRC: {}, OCR: {}) | {} | {} -> {}",
        report.converted_pages,
        djvu_format_chip_label(report.format),
        report.mrc_pages,
        report.pages_ocred,
        size_part,
        elapsed,
        report.output.display()
    )
}

const fn djvu_format_chip_label(fmt: DjvuOutputFormat) -> &'static str {
    match fmt {
        DjvuOutputFormat::Pdf => "PDF",
        DjvuOutputFormat::Epub => "EPUB 3",
        DjvuOutputFormat::Cbz => "CBZ",
        DjvuOutputFormat::Tiff => "TIFF",
        DjvuOutputFormat::Png => "PNG",
        DjvuOutputFormat::Jpeg => "JPEG",
        DjvuOutputFormat::Webp => "WebP",
        DjvuOutputFormat::Text => "Plain Text",
        DjvuOutputFormat::Markdown => "Markdown",
    }
}

const fn djvu_preset_label(preset: DjvuPdfPreset) -> &'static str {
    match preset {
        DjvuPdfPreset::UltraSmall => "Ultra-Small",
        DjvuPdfPreset::Balanced => "Balanced",
        DjvuPdfPreset::HighClarity => "High Clarity",
        DjvuPdfPreset::Lossless => "Lossless",
    }
}

const fn djvu_preset_description(preset: DjvuPdfPreset) -> &'static str {
    match preset {
        DjvuPdfPreset::UltraSmall => {
            "JBIG2 symbol dictionary, JPEG q=55, 100 DPI background, 300 DPI mask (smallest file size)."
        }
        DjvuPdfPreset::Balanced => {
            "JBIG2 symbol dictionary, JPEG q=75, 150 DPI background, 400 DPI mask (recommended default)."
        }
        DjvuPdfPreset::HighClarity => {
            "Lossless JBIG2 generic mask, JPEG q=90, native background, 600 DPI mask (crisp archival clarity)."
        }
        DjvuPdfPreset::Lossless => {
            "CCITT G4 masks, Flate color layers, native DPI throughout (lossless preservation)."
        }
    }
}

fn summarize_selected_paths(paths: &[PathBuf], empty_hint: &str) -> String {
    if paths.is_empty() {
        return empty_hint.to_owned();
    }
    let preview: Vec<String> = paths
        .iter()
        .take(5)
        .map(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| p.display().to_string(), str::to_owned);
            if p.is_dir() { format!("{name}/") } else { name }
        })
        .collect();
    let more = if paths.len() > 5 {
        format!(" (+{} more)", paths.len() - 5)
    } else {
        String::new()
    };
    let noun = if paths.len() == 1 { "item" } else { "items" };
    format!(
        "{} {noun} selected: {}{more}",
        paths.len(),
        preview.join(", ")
    )
}

fn collect_ebook_dir_entries(
    dir: &Path,
    recursive: bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("Failed reading folder {}: {e}", dir.display()))?;
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        children.push(entry.path());
    }
    children.sort();
    for child in children {
        if child.is_dir() {
            if recursive {
                collect_ebook_dir_entries(&child, true, out)?;
            }
        } else if is_ebook_converter_path(&child) {
            out.push(child);
        }
    }
    Ok(())
}

fn discover_ebook_inputs(inputs: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for path in inputs {
        if path.is_dir() {
            collect_ebook_dir_entries(path, recursive, &mut out)?;
        } else if path.is_file() {
            out.push(path.clone());
        }
    }
    Ok(out)
}

fn panel_02_export_pdf(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    if state.converter_mode.get_untracked() == ConverterSourceMode::ActivePdf
        && let Some(active_path) = panes.active().tabs.shown_path()
    {
        let suggested = suggest_converter_mode_for_path(&active_path);
        match suggested {
            ConverterSourceMode::ConvertDjvu => {
                state.converter_mode.set(ConverterSourceMode::ConvertDjvu);
                let inserted = state.djvu_inputs.with(|list| {
                    if list.is_empty() {
                        list.push(active_path);
                        true
                    } else {
                        false
                    }
                });
                if inserted {
                    state.djvu_inputs_rev.update(|r| *r = r.wrapping_add(1));
                }
            }
            ConverterSourceMode::EbookToPdf => {
                state.converter_mode.set(ConverterSourceMode::EbookToPdf);
                let inserted = state.ebook_inputs.with(|list| {
                    if list.is_empty() {
                        list.push(active_path);
                        true
                    } else {
                        false
                    }
                });
                if inserted {
                    state.ebook_inputs_rev.update(|r| *r = r.wrapping_add(1));
                }
            }
            ConverterSourceMode::ActivePdf => {}
        }
    }

    let mode_bar = segmented()
        .child(segment_owned(
            "Active PDF".to_owned(),
            move || state.converter_mode.get() == ConverterSourceMode::ActivePdf,
            move || state.converter_mode.set(ConverterSourceMode::ActivePdf),
        ))
        .child(segment_owned(
            "Convert DjVu".to_owned(),
            move || state.converter_mode.get() == ConverterSourceMode::ConvertDjvu,
            move || state.converter_mode.set(ConverterSourceMode::ConvertDjvu),
        ))
        .child(segment_owned(
            "Ebook / Doc -> PDF".to_owned(),
            move || state.converter_mode.get() == ConverterSourceMode::EbookToPdf,
            move || state.converter_mode.set(ConverterSourceMode::EbookToPdf),
        ));

    view()
        .w_full()
        .gap_4()
        .child(mode_bar)
        .child(dynamic(move || match state.converter_mode.get() {
            ConverterSourceMode::ActivePdf => {
                panel_02_active_pdf_section(state, panes).into_element()
            }
            ConverterSourceMode::ConvertDjvu => {
                panel_02_djvu_section(state, workspaces, live).into_element()
            }
            ConverterSourceMode::EbookToPdf => {
                panel_02_ebook_section(state, workspaces).into_element()
            }
        }))
}

fn panel_02_active_pdf_section(state: AllToolsUiState, panes: Panes) -> impl IntoElement {
    let run_export = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let fmt = state.export_format.get_untracked();
        let dpi = state
            .export_dpi
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(150.0)
            .clamp(72.0, 600.0);
        let range_raw = state.export_pages.get_untracked();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "exported".to_owned());

        let resolve_range = move |pdf_bytes: &[u8]| -> ExportPageRange {
            if range_raw.trim().is_empty() {
                return ExportPageRange::All;
            }
            let count = ecclesia_mupdf::Document::from_bytes(pdf_bytes, "application/pdf")
                .and_then(|d| d.page_count())
                .unwrap_or(0);
            let set = parse_page_range(&range_raw, count);
            if set.is_empty() {
                ExportPageRange::All
            } else {
                ExportPageRange::Pages(set.into_iter().collect())
            }
        };

        match fmt {
            ExportFormatChoice::Png | ExportFormatChoice::Tiff | ExportFormatChoice::Ppm => {
                let pick = pick_paths(OpenDialog::folders().title("Select Output Folder"));
                spawn(async move {
                    let Ok(Some(dirs)) = pick.await else {
                        return;
                    };
                    let Some(out_dir) = dirs.into_iter().next() else {
                        return;
                    };
                    state.set_working();
                    let (raster_fmt, ext) = match fmt {
                        ExportFormatChoice::Tiff => (RasterFormat::Tiff, "tiff"),
                        ExportFormatChoice::Ppm => (RasterFormat::Ppm, "ppm"),
                        _ => (RasterFormat::Png, "png"),
                    };
                    let res = blocking(move || -> Result<usize, String> {
                        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                        let pages_range = resolve_range(&bytes);
                        let opts = RasterExportOptions {
                            format: raster_fmt,
                            dpi,
                            pages: pages_range,
                        };
                        let pages = pdf_to_images(&bytes, &opts).map_err(|e| e.to_string())?;
                        for img in &pages {
                            let dest =
                                out_dir.join(format!("page-{:04}.{ext}", img.page_index + 1));
                            write_atomically(&dest, &img.bytes).map_err(|e| e.to_string())?;
                        }
                        Ok(pages.len())
                    })
                    .await;
                    match res {
                        Ok(Ok(count)) => {
                            state.set_ok(format!("Exported {count} {} images.", fmt.label()));
                        }
                        Ok(Err(err)) => state.set_err(err),
                        Err(err) => state.set_err(err.to_string()),
                    }
                });
            }
            _ => {
                let (ext, filter_name) = match fmt {
                    ExportFormatChoice::Docx => ("docx", "Word Document"),
                    ExportFormatChoice::Xlsx => ("xlsx", "Excel Workbook"),
                    ExportFormatChoice::Pptx => ("pptx", "PowerPoint Presentation"),
                    ExportFormatChoice::Rtf => ("rtf", "Rich Text Format"),
                    ExportFormatChoice::Html => ("html", "HTML Document"),
                    ExportFormatChoice::Txt => ("txt", "Plain Text"),
                    ExportFormatChoice::Markdown => ("md", "Markdown"),
                    _ => ("txt", "Plain Text"),
                };
                let save = SaveDialog::new()
                    .title(format!("Export as {}", fmt.label()))
                    .file_name(format!("{stem}.{ext}"))
                    .filter(FileFilter::new(filter_name, [ext]));
                let answer = pick_save_path(save);
                spawn(async move {
                    let Ok(Some(dest)) = answer.await else {
                        return;
                    };
                    state.set_working();
                    let res = blocking(move || -> Result<(), String> {
                        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                        let range = resolve_range(&bytes);
                        match fmt {
                            ExportFormatChoice::Docx => {
                                let docx = pdf_to_docx(
                                    &bytes,
                                    &DocumentExportOptions {
                                        title: stem,
                                        page_breaks: PageBreakMarkers::Include,
                                    },
                                )
                                .map_err(|e| e.to_string())?;
                                write_atomically(&dest, &docx).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Markdown => {
                                let md = pdf_to_markdown(
                                    &bytes,
                                    &DocumentExportOptions {
                                        title: stem,
                                        page_breaks: PageBreakMarkers::Include,
                                    },
                                )
                                .map_err(|e| e.to_string())?;
                                write_atomically(&dest, md.as_bytes()).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Xlsx => {
                                pdf_to_xlsx(&path, &dest, &range).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Pptx => {
                                pdf_to_pptx(&path, &dest, &range, dpi).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Rtf => {
                                pdf_to_rtf(&path, &dest, &range).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Html => {
                                pdf_to_html(&path, &dest, &range).map_err(|e| e.to_string())
                            }
                            ExportFormatChoice::Txt => {
                                pdf_to_plain_text(&path, &dest, &range).map_err(|e| e.to_string())
                            }
                            _ => Ok(()),
                        }
                    })
                    .await;
                    match res {
                        Ok(Ok(())) => {
                            state.set_ok(format!("Exported {} successfully.", fmt.label()));
                        }
                        Ok(Err(err)) => state.set_err(err),
                        Err(err) => state.set_err(err.to_string()),
                    }
                });
            }
        }
    };

    let format_chips =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(ExportFormatChoice::ALL.into_iter().map(|fmt| {
                button()
                    .accessibility_label(fmt.label())
                    .on_press(move || state.export_format.set(fmt))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.export_format.get() == fmt {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.export_format.get() == fmt {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(fmt.label())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if state.export_format.get() == fmt {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    section_card(
        "Target Format & Export Settings (All 10 Formats)",
        view()
            .gap_3()
            .child(format_chips)
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.export_dpi.get(),
                        move |v| state.export_dpi.set(v),
                        "150".to_owned(),
                        "Image / PPTX DPI (72-600)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.export_pages.get(),
                        move |v| state.export_pages.set(v),
                        "All pages (e.g. 1-3, 5)".to_owned(),
                        "Page range".to_owned(),
                    ))),
            )
            .child(view().flex_row().gap_2().child(pill_button(
                "Export Active PDF...",
                true,
                run_export,
            ))),
    )
}

fn panel_02_djvu_section(
    state: AllToolsUiState,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    let pick_djvu_files = move || {
        let dialog = OpenDialog::files()
            .title("Select DjVu File(s)")
            .multiple(true)
            .filter(FileFilter::new("DjVu Documents", ["djvu", "djv"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            state.djvu_inputs.with(|list| {
                for path in paths {
                    if !list.contains(&path) {
                        list.push(path);
                    }
                }
            });
            state.djvu_inputs_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let pick_djvu_folder = move || {
        let pick = pick_paths(OpenDialog::folders().title("Select Folder of DjVu Files"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            if dirs.is_empty() {
                return;
            }
            state.djvu_inputs.with(|list| {
                for dir in dirs {
                    if !list.contains(&dir) {
                        list.push(dir);
                    }
                }
            });
            state.djvu_inputs_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let clear_djvu_inputs = move || {
        state.djvu_inputs.with(Vec::clear);
        state.djvu_inputs_rev.update(|r| *r = r.wrapping_add(1));
        state.djvu_last_pdf.set(None);
    };

    let cancel_djvu = move || {
        state.djvu_cancel.with(|slot| {
            if let Some(flag) = slot.as_ref() {
                flag.store(true, Ordering::Relaxed);
            }
        });
        state.djvu_progress_text.set("Cancelling...".to_owned());
    };

    let run_djvu_convert = move || {
        if state.djvu_running.get_untracked() {
            return;
        }
        let inputs = state.djvu_inputs.with(|list| list.clone());
        if inputs.is_empty() {
            state.set_err("Select at least one DjVu file or folder first.");
            return;
        }

        let custom_tess =
            configured_tesseract_path(live).or_else(|| current_tesseract_status(live).executable);
        let options = build_djvu_convert_options(state, custom_tess);
        let recursive = state.djvu_recursive.get_untracked();
        let is_single_file = inputs.len() == 1 && inputs[0].is_file();
        let needs_folder = !is_single_file || options.format.is_directory_output();
        let single_stem = inputs[0]
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "converted".to_owned());
        let fmt_ext = options.format.extension();
        let fmt_label = djvu_format_chip_label(options.format);

        let launch_job = move |dest: PathBuf, batch_mode: bool| {
            let cancel = Arc::new(AtomicBool::new(false));
            state
                .djvu_cancel
                .with(|slot| *slot = Some(Arc::clone(&cancel)));
            state.djvu_running.set(true);
            state.djvu_last_pdf.set(None);
            state
                .djvu_progress_text
                .set("Starting DjVu conversion...".to_owned());
            state.set_working();

            let shared_progress: SharedDjvuProgress = Arc::new(Mutex::new(None));

            let poll_progress = Arc::clone(&shared_progress);
            spawn(async move {
                while state.djvu_running.get_untracked() {
                    let snapshot = poll_progress.lock().ok().and_then(|guard| guard.clone());
                    if let Some(snap) = snapshot {
                        state
                            .djvu_progress_text
                            .set(format_djvu_progress_line(&snap));
                    }
                    let _ = blocking(|| std::thread::sleep(Duration::from_millis(120))).await;
                }
            });

            let worker_progress = Arc::clone(&shared_progress);
            let inputs_for_worker = inputs.clone();
            let options_for_worker = options.clone();

            spawn(async move {
                enum JobOutcome {
                    Single(DjvuConvertReport),
                    Batch {
                        succeeded: usize,
                        failed: usize,
                        converted_pages: usize,
                        mrc_pages: usize,
                        pages_ocred: usize,
                        input_bytes: u64,
                        output_bytes: u64,
                        elapsed_ms: u64,
                        first_pdf: Option<PathBuf>,
                        out_dir: PathBuf,
                    },
                }

                let res = blocking(move || -> Result<JobOutcome, DjvuConvertError> {
                    if !batch_mode {
                        let input = &inputs_for_worker[0];
                        let cb_slot = Arc::clone(&worker_progress);
                        let cb = move |progress: DjvuConvertProgress| {
                            if let Ok(mut guard) = cb_slot.lock() {
                                *guard = Some(DjvuProgressSnapshot {
                                    batch_pos: None,
                                    progress,
                                });
                            }
                        };
                        let report = convert_djvu_file(
                            input,
                            &dest,
                            &options_for_worker,
                            Some(&cb),
                            Some(cancel.as_ref()),
                        )?;
                        Ok(JobOutcome::Single(report))
                    } else {
                        let started = Instant::now();
                        let cb_slot = Arc::clone(&worker_progress);
                        let cb =
                            move |file_idx: usize,
                                  total_files: usize,
                                  _path: &Path,
                                  progress: DjvuConvertProgress| {
                                if let Ok(mut guard) = cb_slot.lock() {
                                    *guard = Some(DjvuProgressSnapshot {
                                        batch_pos: Some((file_idx, total_files)),
                                        progress,
                                    });
                                }
                            };
                        let batch = convert_djvu_batch(
                            &inputs_for_worker,
                            &dest,
                            recursive,
                            &options_for_worker,
                            Some(&cb),
                            Some(cancel.as_ref()),
                        )?;
                        let mut converted_pages = 0usize;
                        let mut mrc_pages = 0usize;
                        let mut pages_ocred = 0usize;
                        let mut input_bytes = 0u64;
                        let mut output_bytes = 0u64;
                        let mut first_pdf = None;
                        for outcome in &batch.outcomes {
                            if let Some(rep) = outcome.report.as_ref() {
                                converted_pages =
                                    converted_pages.saturating_add(rep.converted_pages);
                                mrc_pages = mrc_pages.saturating_add(rep.mrc_pages);
                                pages_ocred = pages_ocred.saturating_add(rep.pages_ocred);
                                input_bytes = input_bytes.saturating_add(rep.input_bytes);
                                output_bytes = output_bytes.saturating_add(rep.output_bytes);
                                if first_pdf.is_none() && rep.format == DjvuOutputFormat::Pdf {
                                    first_pdf = Some(rep.output.clone());
                                }
                            }
                        }
                        let elapsed_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        Ok(JobOutcome::Batch {
                            succeeded: batch.succeeded,
                            failed: batch.failed,
                            converted_pages,
                            mrc_pages,
                            pages_ocred,
                            input_bytes,
                            output_bytes,
                            elapsed_ms,
                            first_pdf,
                            out_dir: dest,
                        })
                    }
                })
                .await;

                state.djvu_running.set(false);
                state.djvu_cancel.with(|slot| *slot = None);
                state.djvu_progress_text.set(String::new());

                match res {
                    Ok(Ok(JobOutcome::Single(report))) => {
                        if report.format == DjvuOutputFormat::Pdf {
                            state.djvu_last_pdf.set(Some(report.output.clone()));
                        }
                        state.set_ok(format_djvu_single_summary(&report));
                    }
                    Ok(Ok(JobOutcome::Batch {
                        succeeded,
                        failed,
                        converted_pages,
                        mrc_pages,
                        pages_ocred,
                        input_bytes,
                        output_bytes,
                        elapsed_ms,
                        first_pdf,
                        out_dir,
                    })) => {
                        state.djvu_last_pdf.set(first_pdf);
                        let size_part = format_size_delta(input_bytes, output_bytes);
                        let elapsed = format_elapsed_ms(elapsed_ms);
                        state.set_ok(format!(
                            "Batch complete: {succeeded} succeeded, {failed} failed ({converted_pages} pages, MRC: {mrc_pages}, OCR: {pages_ocred}) | {size_part} | {elapsed} -> {}",
                            out_dir.display()
                        ));
                    }
                    Ok(Err(DjvuConvertError::Cancelled)) => {
                        state.set_err("DjVu conversion cancelled.");
                    }
                    Ok(Err(err)) => state.set_err(err.to_string()),
                    Err(err) => state.set_err(err.to_string()),
                }
            });
        };

        if needs_folder {
            let pick =
                pick_paths(OpenDialog::folders().title("Select Output Folder for DjVu Conversion"));
            spawn(async move {
                let Ok(Some(dirs)) = pick.await else {
                    return;
                };
                let Some(out_dir) = dirs.into_iter().next() else {
                    return;
                };
                launch_job(out_dir, !is_single_file);
            });
        } else {
            let save = SaveDialog::new()
                .title(format!("Convert DjVu to {fmt_label}"))
                .file_name(format!("{single_stem}.{fmt_ext}"))
                .filter(FileFilter::new(fmt_label, [fmt_ext]));
            let answer = pick_save_path(save);
            spawn(async move {
                let Ok(Some(dest)) = answer.await else {
                    return;
                };
                launch_job(dest, false);
            });
        }
    };

    let format_chips =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(DjvuOutputFormat::ALL.into_iter().map(|fmt| {
                let label = djvu_format_chip_label(fmt);
                button()
                    .accessibility_label(label)
                    .on_press(move || state.djvu_format.set(fmt))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.djvu_format.get() == fmt {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.djvu_format.get() == fmt {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(label)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if state.djvu_format.get() == fmt {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    let epub_layout_bar = when(
        move || state.djvu_format.get() == DjvuOutputFormat::Epub,
        move || {
            view()
                .gap_1p5()
                .child(
                    text("EPUB 3 Layout")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    segmented()
                        .child(segment_owned(
                            "Fixed Layout".to_owned(),
                            move || state.djvu_epub_layout.get() == EpubLayout::Fixed,
                            move || state.djvu_epub_layout.set(EpubLayout::Fixed),
                        ))
                        .child(segment_owned(
                            "Reflowable".to_owned(),
                            move || state.djvu_epub_layout.get() == EpubLayout::Reflowable,
                            move || state.djvu_epub_layout.set(EpubLayout::Reflowable),
                        )),
                )
        },
    );

    let pdf_preset_bar = when(
        move || state.djvu_format.get() == DjvuOutputFormat::Pdf,
        move || {
            let presets = [
                DjvuPdfPreset::UltraSmall,
                DjvuPdfPreset::Balanced,
                DjvuPdfPreset::HighClarity,
                DjvuPdfPreset::Lossless,
            ];
            let mut seg = segmented();
            for preset in presets {
                seg = seg.child(segment_owned(
                    djvu_preset_label(preset).to_owned(),
                    move || state.djvu_preset.get() == preset,
                    move || state.djvu_preset.set(preset),
                ));
            }
            view()
                .gap_1p5()
                .child(
                    text("Quality / Size Preset")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().muted_foreground),
                )
                .child(seg)
                .child(status_caption(move || {
                    djvu_preset_description(state.djvu_preset.get()).to_owned()
                }))
        },
    );

    let ocr_mode_bar = segmented()
        .child(segment_owned(
            "Off".to_owned(),
            move || state.djvu_ocr_mode.get() == DjvuOcrMode::Off,
            move || state.djvu_ocr_mode.set(DjvuOcrMode::Off),
        ))
        .child(segment_owned(
            "Missing Text".to_owned(),
            move || state.djvu_ocr_mode.get() == DjvuOcrMode::MissingTextOnly,
            move || state.djvu_ocr_mode.set(DjvuOcrMode::MissingTextOnly),
        ))
        .child(segment_owned(
            "Force All".to_owned(),
            move || state.djvu_ocr_mode.get() == DjvuOcrMode::ForceAll,
            move || state.djvu_ocr_mode.set(DjvuOcrMode::ForceAll),
        ));

    let ocr_details = when(
        move || state.djvu_ocr_mode.get() != DjvuOcrMode::Off,
        move || {
            let status_line = format_tesseract_status(&current_tesseract_status(live));
            view()
                .gap_2()
                .child(labeled_field(
                    move || state.djvu_ocr_lang.get(),
                    move |v| state.djvu_ocr_lang.set(v),
                    "eng".to_owned(),
                    "OCR Language (e.g. eng, eng+deu)".to_owned(),
                ))
                .child(status_caption(move || status_line.clone()))
        },
    );

    let advanced_section = when(
        move || state.djvu_show_advanced.get(),
        move || {
            let mask_chips = view().flex_row().flex_wrap().gap_1p5().children(
                DjvuMaskChoice::ALL.into_iter().map(|choice| {
                    button()
                        .accessibility_label(choice.label())
                        .on_press(move || state.djvu_mask_codec.set(choice))
                        .h(px(26.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(move || {
                            if state.djvu_mask_codec.get() == choice {
                                theme().primary
                            } else {
                                theme().border
                            }
                        })
                        .bg(move || {
                            if state.djvu_mask_codec.get() == choice {
                                theme().primary
                            } else {
                                theme().secondary
                            }
                        })
                        .child(
                            text(choice.label())
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || {
                                    if state.djvu_mask_codec.get() == choice {
                                        theme().primary_foreground
                                    } else {
                                        theme().secondary_foreground
                                    }
                                }),
                        )
                }),
            );
            view()
                .w_full()
                .p_3()
                .gap_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(
                    view()
                        .gap_1p5()
                        .child(
                            text("1-Bit Mask Codec")
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(mask_chips),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_3()
                        .child(view().flex_1().child(labeled_field(
                            move || state.djvu_dpi.get(),
                            move |v| state.djvu_dpi.set(v),
                            "Native (or 72-600)".to_owned(),
                            "Target DPI".to_owned(),
                        )))
                        .child(view().flex_1().child(labeled_field(
                            move || state.djvu_quality.get(),
                            move |v| state.djvu_quality.set(v),
                            "Preset default (40-98)".to_owned(),
                            "JPEG Quality".to_owned(),
                        )))
                        .child(view().flex_1().child(labeled_field(
                            move || state.djvu_pages.get(),
                            move |v| state.djvu_pages.set(v),
                            "All pages (e.g. 1-10, 15)".to_owned(),
                            "Page Range".to_owned(),
                        ))),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(toggle_chip(
                            "Preserve Bookmarks",
                            state.djvu_preserve_bookmarks,
                        ))
                        .child(toggle_chip("Preserve Links", state.djvu_preserve_links))
                        .child(toggle_chip("Preserve Text", state.djvu_preserve_text)),
                )
        },
    );

    view().w_full().gap_4().child(section_card(
        "DjVu Multi-Format Converter (MRC PDF, EPUB 3, CBZ, TIFF, Images, Text)",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(pill_button(
                        "Select DjVu File(s)...",
                        false,
                        pick_djvu_files,
                    ))
                    .child(pill_button("Select Folder...", false, pick_djvu_folder))
                    .child(pill_button("Clear", false, clear_djvu_inputs))
                    .child(when(
                        move || {
                            let _rev = state.djvu_inputs_rev.get();
                            state.djvu_inputs.with(|v| v.iter().any(|p| p.is_dir()))
                        },
                        move || toggle_chip("Include subfolders", state.djvu_recursive),
                    )),
            )
            .child(report_box(move || {
                let _rev = state.djvu_inputs_rev.get();
                state.djvu_inputs.with(|list| {
                    summarize_selected_paths(
                        list,
                        "No DjVu files selected. Pick one or more .djvu / .djv files or a folder.",
                    )
                })
            }))
            .child(
                view()
                    .gap_1p5()
                    .child(
                        text("Output Format")
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(format_chips),
            )
            .child(epub_layout_bar)
            .child(pdf_preset_bar)
            .child(
                view()
                    .gap_1p5()
                    .child(
                        text("OCR During Conversion")
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(ocr_mode_bar)
                    .child(ocr_details),
            )
            .child(
                view()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .child(toggle_chip("Advanced Options", state.djvu_show_advanced)),
                    )
                    .child(advanced_section),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(pill_button("Convert...", true, run_djvu_convert))
                    .child(when(
                        move || state.djvu_running.get(),
                        move || pill_button("Cancel", false, cancel_djvu),
                    ))
                    .child(when(
                        move || state.djvu_last_pdf.get().is_some(),
                        move || {
                            pill_button("Open PDF in EcclesiaPDF", false, move || {
                                if let Some(pdf_path) = state.djvu_last_pdf.get_untracked() {
                                    workspaces.open_paths(vec![pdf_path]);
                                    state.close();
                                }
                            })
                        },
                    )),
            )
            .child(when(
                move || !state.djvu_progress_text.get().is_empty(),
                move || status_caption(move || state.djvu_progress_text.get()),
            )),
    ))
}

fn panel_02_ebook_section(state: AllToolsUiState, workspaces: Workspaces) -> impl IntoElement {
    let pick_ebook_files = move || {
        let dialog = OpenDialog::files()
            .title("Select Ebook or Document File(s)")
            .multiple(true)
            .filter(FileFilter::new(
                "Ebooks & Documents",
                [
                    "epub", "mobi", "prc", "fb2", "xps", "oxps", "cbz", "svg", "md", "html", "htm",
                ],
            ));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            state.ebook_inputs.with(|list| {
                for path in paths {
                    if !list.contains(&path) {
                        list.push(path);
                    }
                }
            });
            state.ebook_inputs_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let pick_ebook_folder = move || {
        let pick = pick_paths(OpenDialog::folders().title("Select Folder of Ebooks / Documents"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            if dirs.is_empty() {
                return;
            }
            state.ebook_inputs.with(|list| {
                for dir in dirs {
                    if !list.contains(&dir) {
                        list.push(dir);
                    }
                }
            });
            state.ebook_inputs_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let clear_ebook_inputs = move || {
        state.ebook_inputs.with(Vec::clear);
        state.ebook_inputs_rev.update(|r| *r = r.wrapping_add(1));
        state.ebook_last_pdf.set(None);
    };

    let run_ebook_convert = move || {
        let inputs = state.ebook_inputs.with(|list| list.clone());
        if inputs.is_empty() {
            state.set_err("Select at least one ebook or document file or folder first.");
            return;
        }
        let options = build_ebook_pdf_options(state);
        let recursive = state.ebook_recursive.get_untracked();
        let is_single_file = inputs.len() == 1 && inputs[0].is_file();

        let convert_one = |input: &Path,
                           dest: &Path,
                           opts: &ecclesia_core::ebook_pdf::EbookPdfOptions|
         -> Result<(usize, u64, u64, usize), String> {
            let ext = input
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if is_convertible_ebook_or_markup_ext(ext) {
                let rep =
                    convert_ebook_to_pdf_file(input, dest, opts).map_err(|e| e.to_string())?;
                Ok((
                    rep.page_count,
                    rep.input_bytes,
                    rep.output_bytes,
                    rep.outline_entries,
                ))
            } else {
                let input_bytes = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
                let pdf_bytes = create_pdf_from_files(&[input.to_path_buf()], opts.paper)
                    .map_err(|e| e.to_string())?;
                let page_count =
                    ecclesia_mupdf::Document::from_bytes(&pdf_bytes, "application/pdf")
                        .and_then(|d| d.page_count())
                        .unwrap_or(0);
                write_atomically(dest, &pdf_bytes).map_err(|e| e.to_string())?;
                Ok((page_count, input_bytes, pdf_bytes.len() as u64, 0))
            }
        };

        if is_single_file {
            let input = inputs[0].clone();
            let stem = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "converted".to_owned());
            let save = SaveDialog::new()
                .title("Convert Ebook / Document to PDF")
                .file_name(format!("{stem}.pdf"))
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
            let answer = pick_save_path(save);
            spawn(async move {
                let Ok(Some(dest)) = answer.await else {
                    return;
                };
                state.ebook_last_pdf.set(None);
                state.set_working();
                let dest_copy = dest.clone();
                let res = blocking(move || -> Result<String, String> {
                    let started = Instant::now();
                    let (pages, in_bytes, out_bytes, outlines) =
                        convert_one(&input, &dest, &options)?;
                    let elapsed = format_elapsed_ms(
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    );
                    let size_part = format_size_delta(in_bytes, out_bytes);
                    let outline_part = if outlines > 0 {
                        format!(", {outlines} bookmarks")
                    } else {
                        String::new()
                    };
                    Ok(format!(
                        "Converted {pages} page(s){outline_part} to PDF | {size_part} | {elapsed} -> {}",
                        dest.display()
                    ))
                })
                .await;
                match res {
                    Ok(Ok(summary)) => {
                        state.ebook_last_pdf.set(Some(dest_copy));
                        state.set_ok(summary);
                    }
                    Ok(Err(err)) => state.set_err(err),
                    Err(err) => state.set_err(err.to_string()),
                }
            });
        } else {
            let pick =
                pick_paths(OpenDialog::folders().title("Select Output Folder for Converted PDFs"));
            spawn(async move {
                let Ok(Some(dirs)) = pick.await else {
                    return;
                };
                let Some(out_dir) = dirs.into_iter().next() else {
                    return;
                };
                state.ebook_last_pdf.set(None);
                state.set_working();
                let res = blocking(move || -> Result<(String, Option<PathBuf>), String> {
                    let started = Instant::now();
                    let discovered = discover_ebook_inputs(&inputs, recursive)?;
                    if discovered.is_empty() {
                        return Err(
                            "No supported ebook or document files found in selection.".to_owned()
                        );
                    }
                    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
                    let mut used = HashSet::new();
                    let mut succeeded = 0usize;
                    let mut failed = 0usize;
                    let mut total_pages = 0usize;
                    let mut total_in = 0u64;
                    let mut total_out = 0u64;
                    let mut first_pdf = None;
                    for input in &discovered {
                        let dest = allocate_unique_pdf_output(&out_dir, input, &mut used);
                        match convert_one(input, &dest, &options) {
                            Ok((pages, in_b, out_b, _)) => {
                                succeeded += 1;
                                total_pages = total_pages.saturating_add(pages);
                                total_in = total_in.saturating_add(in_b);
                                total_out = total_out.saturating_add(out_b);
                                if first_pdf.is_none() {
                                    first_pdf = Some(dest);
                                }
                            }
                            Err(_) => {
                                failed += 1;
                            }
                        }
                    }
                    let elapsed = format_elapsed_ms(
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    );
                    let size_part = format_size_delta(total_in, total_out);
                    Ok((
                        format!(
                            "Batch converted {succeeded} succeeded, {failed} failed ({total_pages} pages) | {size_part} | {elapsed} -> {}",
                            out_dir.display()
                        ),
                        first_pdf,
                    ))
                })
                .await;
                match res {
                    Ok(Ok((summary, first_pdf))) => {
                        state.ebook_last_pdf.set(first_pdf);
                        state.set_ok(summary);
                    }
                    Ok(Err(err)) => state.set_err(err),
                    Err(err) => state.set_err(err.to_string()),
                }
            });
        }
    };

    let paper_chips =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(EbookPaperChoice::ALL.into_iter().map(|paper| {
                button()
                    .accessibility_label(paper.label())
                    .on_press(move || state.ebook_paper.set(paper))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.ebook_paper.get() == paper {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.ebook_paper.get() == paper {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(paper.label())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if state.ebook_paper.get() == paper {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    let orientation_bar = segmented()
        .child(segment_owned(
            "Portrait".to_owned(),
            move || !state.ebook_landscape.get(),
            move || state.ebook_landscape.set(false),
        ))
        .child(segment_owned(
            "Landscape".to_owned(),
            move || state.ebook_landscape.get(),
            move || state.ebook_landscape.set(true),
        ));

    section_card(
        "Ebook & Document -> Vector PDF (EPUB, MOBI, PRC, FB2, XPS, CBZ, SVG, MD, HTML)",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(pill_button("Select File(s)...", false, pick_ebook_files))
                    .child(pill_button("Select Folder...", false, pick_ebook_folder))
                    .child(pill_button("Clear", false, clear_ebook_inputs))
                    .child(toggle_chip("Include subfolders", state.ebook_recursive)),
            )
            .child(report_box(move || {
                let _rev = state.ebook_inputs_rev.get();
                state.ebook_inputs.with(|list| {
                    summarize_selected_paths(
                        list,
                        "No files selected. Pick EPUB, MOBI, FB2, XPS, CBZ, SVG, Markdown, or HTML files or a folder.",
                    )
                })
            }))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(
                        view()
                            .gap_1p5()
                            .child(
                                text("Paper Size")
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().muted_foreground),
                            )
                            .child(paper_chips),
                    )
                    .child(
                        view()
                            .gap_1p5()
                            .child(
                                text("Orientation")
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().muted_foreground),
                            )
                            .child(orientation_bar),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.ebook_margin_pt.get(),
                        move |v| state.ebook_margin_pt.set(v),
                        "54".to_owned(),
                        "Margins (pt)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.ebook_font_size.get(),
                        move |v| state.ebook_font_size.set(v),
                        "11".to_owned(),
                        "Font Size (pt)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.ebook_font_family.get(),
                        move |v| state.ebook_font_family.set(v),
                        "Default book font (optional)".to_owned(),
                        "Font Family".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.ebook_pages.get(),
                        move |v| state.ebook_pages.set(v),
                        "All pages (e.g. 1-20)".to_owned(),
                        "Page Range".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(pill_button("Convert to PDF...", true, run_ebook_convert))
                    .child(when(
                        move || state.ebook_last_pdf.get().is_some(),
                        move || {
                            pill_button("Open PDF in EcclesiaPDF", false, move || {
                                if let Some(pdf_path) = state.ebook_last_pdf.get_untracked() {
                                    workspaces.open_paths(vec![pdf_path]);
                                    state.close();
                                }
                            })
                        },
                    )),
            ),
    )
}

fn panel_03_combine_files(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let add_files = move || {
        let dialog = OpenDialog::files()
            .title("Add Files to Combine (PDF, Images, Markdown, HTML, TXT)")
            .multiple(true)
            .filter(FileFilter::new(
                "Combinable Files",
                ["pdf", "png", "jpg", "jpeg", "md", "html", "htm", "txt"],
            ));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            state.combine_files.with(|list| {
                for path in paths {
                    list.push(StagedCombineFile {
                        path,
                        range_spec: String::new(),
                    });
                }
            });
            state.combine_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let add_active = move || {
        if let Some(path) = active_pdf_or_err(state, panes) {
            state.combine_files.with(|list| {
                list.push(StagedCombineFile {
                    path,
                    range_spec: String::new(),
                });
            });
            state.combine_rev.update(|r| *r = r.wrapping_add(1));
        }
    };

    let clear_staged = move || {
        state.combine_files.with(Vec::clear);
        state.combine_rev.update(|r| *r = r.wrapping_add(1));
    };

    let merge_now = move || {
        let staged = state.combine_files.with(|v| v.clone());
        if staged.is_empty() {
            state.set_err("Add at least one file to combine.");
            return;
        }
        let auto_bookmarks = state.combine_bookmarks.get_untracked();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Combined PDF",
            "combined.pdf",
            move |dest| {
                let mut sources = Vec::with_capacity(staged.len());
                for item in &staged {
                    let mut src = StagedCombineSource::from_path(item.path.clone());
                    if !item.range_spec.trim().is_empty()
                        && let Ok(bytes) = std::fs::read(&item.path)
                        && let Ok(doc) =
                            ecclesia_mupdf::Document::from_bytes(&bytes, "application/pdf")
                        && let Ok(count) = doc.page_count()
                    {
                        let set = parse_page_range(&item.range_spec, count);
                        if !set.is_empty() {
                            src.page_range = Some(set.into_iter().collect());
                        }
                    }
                    sources.push(src);
                }
                let rep = combine_staged_files(&sources, &dest, auto_bookmarks)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Combined {} files into {} pages ({} bookmarks): {}",
                    rep.sources_merged,
                    rep.total_pages,
                    rep.bookmarks_created,
                    rep.output_path.display()
                ))
            },
        );
    };

    section_card(
        "Staged Multi-File Combine & Auto-Bookmarks",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Add Files...", false, add_files))
                    .child(pill_button("Add Active PDF", false, add_active))
                    .child(toggle_chip("Auto-Bookmarks", state.combine_bookmarks))
                    .child(pill_button("Clear List", false, clear_staged))
                    .child(pill_button("Combine & Save PDF...", true, merge_now)),
            )
            .child(dynamic(move || {
                let _rev = state.combine_rev.get();
                let list = state.combine_files.with(|v| v.clone());
                if list.is_empty() {
                    return status_caption(|| {
                        "Stage PDFs, images, Markdown, HTML, or text files to merge with automatic bookmarks."
                            .to_owned()
                    })
                    .into_element();
                }
                view()
                    .w_full()
                    .gap_1p5()
                    .children(list.into_iter().enumerate().map(|(idx, item)| {
                        let name = item
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| item.path.display().to_string());
                        view()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().background)
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                text(format!("{}. {name}", idx + 1))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .number_of_lines(1u32)
                                    .text_size(px(12.5))
                                    .text_color(move || theme().foreground),
                            )
                            .child(pill_button("Remove", false, move || {
                                state.combine_files.with(|v| {
                                    if idx < v.len() {
                                        v.remove(idx);
                                    }
                                });
                                state.combine_rev.update(|r| *r = r.wrapping_add(1));
                            }))
                    }))
                    .into_element()
            })),
    )
}

fn panel_04_pdf_portfolio(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let create_portfolio = move || {
        let dialog = OpenDialog::files()
            .title("Select Files to Bundle into PDF Portfolio")
            .multiple(true);
        let pick = pick_paths(dialog);
        let title = state.portfolio_title.get_untracked();
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            save_pdf_via_writer(
                state,
                workspaces,
                "Save PDF Portfolio",
                "portfolio.pdf",
                move |dest| {
                    let mut entries = Vec::with_capacity(paths.len());
                    for p in &paths {
                        entries.push(PortfolioEntry::from_path(p, "").map_err(|e| e.to_string())?);
                    }
                    let summary =
                        create_pdf_portfolio(&title, &entries, &dest).map_err(|e| e.to_string())?;
                    Ok(format!(
                        "Created PDF Portfolio with {} embedded files ({} KB).",
                        summary.item_count,
                        summary.total_embedded_bytes / 1024
                    ))
                },
            );
        });
    };

    let list_active = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            match blocking(move || list_portfolio_items(&path).map_err(|e| e.to_string())).await {
                Ok(Ok(items)) => {
                    let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
                    let count = names.len();
                    state.portfolio_items.with(|slot| *slot = names);
                    state.portfolio_rev.update(|r| *r = r.wrapping_add(1));
                    state.set_ok(format!("Found {count} embedded portfolio files."));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let extract_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let first_name = state.portfolio_items.with(|v| v.first().cloned());
        let Some(name) = first_name else {
            state.set_err("Click 'List Active Portfolio' first to locate embedded items.");
            return;
        };
        let save = SaveDialog::new()
            .title("Extract Portfolio Item")
            .file_name(name.clone());
        let answer = pick_save_path(save);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            state.set_working();
            match blocking(move || {
                extract_portfolio_item(&path, &name, &dest).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(())) => state.set_ok("Extracted portfolio item successfully."),
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let remove_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let first_name = state.portfolio_items.with(|v| v.first().cloned());
        let Some(name) = first_name else {
            state.set_err("Click 'List Active Portfolio' first to locate embedded items.");
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Updated Portfolio PDF",
            "portfolio-updated.pdf",
            move |dest| {
                remove_portfolio_item(&path, &name, &dest).map_err(|e| e.to_string())?;
                Ok(format!("Removed portfolio item '{name}'."))
            },
        );
    };

    section_card(
        "ISO 32000 PDF Portfolio (/Collection + /EmbeddedFiles)",
        view()
            .gap_3()
            .child(labeled_field(
                move || state.portfolio_title.get(),
                move |v| state.portfolio_title.set(v),
                "Portfolio cover title".to_owned(),
                "Portfolio Cover Title".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Create Portfolio...", true, create_portfolio))
                    .child(pill_button("List Active Portfolio", false, list_active))
                    .child(pill_button("Extract First Item...", false, extract_first))
                    .child(pill_button("Remove First Item...", false, remove_first)),
            )
            .child(dynamic(move || {
                let _rev = state.portfolio_rev.get();
                let items = state.portfolio_items.with(|v| v.clone());
                report_box(move || {
                    if items.is_empty() {
                        "No portfolio items listed yet.".to_owned()
                    } else {
                        format!("Portfolio entries ({}):\n{}", items.len(), items.join("\n"))
                    }
                })
                .into_element()
            })),
    )
}

// =============================================================================
// Category B: Edit PDF (Tools 5..=13)
// =============================================================================

fn panel_05_edit_pdf(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let inspect_page = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        state.set_working();
        spawn(async move {
            let res = blocking(move || -> Result<(String, String), String> {
                let model = inspect_editable_page(&path, page).map_err(|e| e.to_string())?;
                let blocks = if model.text_blocks.is_empty() {
                    format!("Page {}: no text blocks detected.", page + 1)
                } else {
                    model
                        .text_blocks
                        .iter()
                        .take(12)
                        .map(|b| {
                            let preview: String = b.text.chars().take(72).collect();
                            format!(
                                "#{} [{} {:.1}pt]: {}",
                                b.index + 1,
                                b.font_name,
                                b.font_size_pt,
                                preview.trim()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let imgs = if model.images.is_empty() {
                    format!("Page {}: no embedded images found.", page + 1)
                } else {
                    model
                        .images
                        .iter()
                        .map(|im| {
                            format!(
                                "#{} ({}x{} px, {})",
                                im.index + 1,
                                im.width,
                                im.height,
                                im.color_space
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                Ok((blocks, imgs))
            })
            .await;
            match res {
                Ok(Ok((blocks, imgs))) => {
                    state.edit_blocks_summary.set(blocks);
                    state.edit_images_summary.set(imgs);
                    state.set_ok(format!("Inspected editable page {} model.", page + 1));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let apply_text = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let old_txt = state.edit_old_text.get_untracked();
        let new_txt = state.edit_new_text.get_untracked();
        let font_size_pt = state
            .edit_font_size
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(11.0)
            .clamp(6.0, 96.0);
        let style = TextStyleOverride {
            font_size_pt: Some(font_size_pt),
            allow_invalidate_signatures: true,
            ..TextStyleOverride::default()
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Edited Text PDF",
            "edited-text.pdf",
            move |dest| {
                let outcome =
                    apply_text_block_edit(&path, &dest, page, &old_txt, &new_txt, Some(&style))
                        .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Edited page {} ({} wrapped lines).",
                    outcome.page + 1,
                    outcome.wrapped_lines.len()
                ))
            },
        );
    };

    let rotate_first_img = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Rotated Image PDF",
            "image-rotated.pdf",
            move |dest| {
                let outcome =
                    transform_embedded_image(&path, &dest, page, 0, &ImageTransformOp::Rotate90)
                        .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Rotated image {} on page {} ({}x{} px).",
                    outcome.resource_name,
                    page + 1,
                    outcome.new_width,
                    outcome.new_height
                ))
            },
        );
    };

    let flip_first_img = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Flipped Image PDF",
            "image-flipped.pdf",
            move |dest| {
                let outcome =
                    transform_embedded_image(&path, &dest, page, 0, &ImageTransformOp::FlipH)
                        .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Flipped image {} horizontally on page {} ({}x{} px).",
                    outcome.resource_name,
                    page + 1,
                    outcome.new_width,
                    outcome.new_height
                ))
            },
        );
    };

    let replace_first_img = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let pick = pick_paths(
            OpenDialog::files()
                .title("Pick Replacement JPEG Image")
                .filter(FileFilter::new(t!("filter.images"), ["jpg", "jpeg"])),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(img_path) = paths.into_iter().next() else {
                return;
            };
            save_pdf_via_writer(
                state,
                workspaces,
                "Save Replaced Image PDF",
                "image-replaced.pdf",
                move |dest| {
                    let bytes = std::fs::read(&img_path).map_err(|e| e.to_string())?;
                    let model = inspect_editable_page(&path, page).map_err(|e| e.to_string())?;
                    let (w, h) = model
                        .images
                        .first()
                        .map_or((600, 400), |im| (im.width.max(1), im.height.max(1)));
                    let outcome = transform_embedded_image(
                        &path,
                        &dest,
                        page,
                        0,
                        &ImageTransformOp::ReplaceJpeg {
                            width: w,
                            height: h,
                            bytes,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(format!(
                        "Replaced image {} on page {} ({}x{} px).",
                        outcome.resource_name,
                        page + 1,
                        outcome.new_width,
                        outcome.new_height
                    ))
                },
            );
        });
    };

    view()
        .w_full()
        .gap_3()
        .child(section_card(
            "Direct Text Block & Embedded Image Editor",
            view()
                .gap_2p5()
                .child(labeled_field(
                    move || state.edit_old_text.get(),
                    move |v| state.edit_old_text.set(v),
                    "Existing text block substring".to_owned(),
                    "Find text".to_owned(),
                ))
                .child(labeled_field(
                    move || state.edit_new_text.get(),
                    move |v| state.edit_new_text.set(v),
                    "Replacement text".to_owned(),
                    "Replace with".to_owned(),
                ))
                .child(labeled_field(
                    move || state.edit_font_size.get(),
                    move |v| state.edit_font_size.set(v),
                    "11".to_owned(),
                    "Font size (pt)".to_owned(),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(pill_button(
                            "Inspect Page Blocks & Images",
                            false,
                            inspect_page,
                        ))
                        .child(pill_button("Apply Text Edit...", true, apply_text))
                        .child(pill_button("Rotate Img 90 deg...", false, rotate_first_img))
                        .child(pill_button("Flip Img H...", false, flip_first_img))
                        .child(pill_button("Replace Image...", false, replace_first_img)),
                ),
        ))
        .child(section_card(
            "Detected Blocks & Embedded Images",
            view()
                .gap_2()
                .child(report_box(move || {
                    let b = state.edit_blocks_summary.get();
                    if b.is_empty() {
                        "Click 'Inspect Page Blocks & Images' to inspect the active page."
                            .to_owned()
                    } else {
                        b
                    }
                }))
                .child(report_box(move || {
                    let i = state.edit_images_summary.get();
                    if i.is_empty() {
                        "Embedded image inventory will appear here.".to_owned()
                    } else {
                        i
                    }
                })),
        ))
}

fn panel_06_edit_links(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let list_links = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        state.set_working();
        spawn(async move {
            match blocking(move || list_page_links(&path, page).map_err(|e| e.to_string())).await {
                Ok(Ok(links)) => {
                    let text = if links.is_empty() {
                        format!("Page {}: 0 /Link annotations.", page + 1)
                    } else {
                        links
                            .iter()
                            .map(|l| format!("#{}: {:?} rect={:?}", l.index + 1, l.target, l.rect))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.links_summary.set(text);
                    state.set_ok(format!("Found {} links on page {}.", links.len(), page + 1));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let add_uri_link = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let url = state.link_url.get_untracked();
        let rect = parse_rect_csv(&state.link_rect_spec.get_untracked())
            .unwrap_or([72.0, 720.0, 260.0, 742.0]);
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Added URI Link",
            "with-link.pdf",
            move |dest| {
                add_link_annotation(&path, page, rect, &LinkTarget::Uri(url), &dest)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Added URI link on page {}.", page + 1))
            },
        );
    };

    let add_page_link = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let target_page = state
            .link_target_page
            .get_untracked()
            .trim()
            .parse::<usize>()
            .unwrap_or(1)
            .saturating_sub(1);
        let rect = parse_rect_csv(&state.link_rect_spec.get_untracked())
            .unwrap_or([72.0, 720.0, 260.0, 742.0]);
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Internal Page Link",
            "with-page-link.pdf",
            move |dest| {
                add_link_annotation(
                    &path,
                    page,
                    rect,
                    &LinkTarget::InternalPage {
                        page: target_page,
                        y_pt: None,
                    },
                    &dest,
                )
                .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Added internal link on page {} -> page {}.",
                    page + 1,
                    target_page + 1
                ))
            },
        );
    };

    let auto_detect = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Auto-Detected URLs",
            "auto-linked.pdf",
            move |dest| {
                let count = auto_detect_url_links(&path, &dest).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Auto-detected and created {count} clickable URL links."
                ))
            },
        );
    };

    let delete_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF after Removing First Link",
            "link-removed.pdf",
            move |dest| {
                delete_link_annotation(&path, page, 0, &dest).map_err(|e| e.to_string())?;
                Ok(format!("Deleted link #1 on page {}.", page + 1))
            },
        );
    };

    section_card(
        "Link Annotations & Automatic URL Detection",
        view()
            .gap_3()
            .child(labeled_field(
                move || state.link_url.get(),
                move |v| state.link_url.set(v),
                "https://example.org".to_owned(),
                "Target URI".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.link_target_page.get(),
                        move |v| state.link_target_page.set(v),
                        "1".to_owned(),
                        "GoTo Page (1-based)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.link_rect_spec.get(),
                        move |v| state.link_rect_spec.set(v),
                        "72,720,260,742".to_owned(),
                        "Rect (x0,y0,x1,y1 pt)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("List Page Links", false, list_links))
                    .child(pill_button("Add URI Link...", true, add_uri_link))
                    .child(pill_button("Add Page Link...", false, add_page_link))
                    .child(pill_button("Auto-Detect URLs...", false, auto_detect))
                    .child(pill_button("Delete First Link...", false, delete_first)),
            )
            .child(report_box(move || {
                let s = state.links_summary.get();
                if s.is_empty() {
                    "Click 'List Page Links' to inspect links on the current page, or run Auto-Detect URLs across the whole document."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_07_crop_boxes(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let inspect_boxes = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        state.set_working();
        spawn(async move {
            match blocking(move || read_page_boxes(&path, page).map_err(|e| e.to_string())).await {
                Ok(Ok(boxes)) => {
                    state.set_ok(format!(
                        "Page {} boxes: Media={:?}, Crop={:?}, Bleed={:?}, Trim={:?}, Art={:?}",
                        page + 1,
                        boxes.media,
                        boxes.crop,
                        boxes.bleed,
                        boxes.trim,
                        boxes.art
                    ));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let apply_crop_margins = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let top: f32 = state
            .crop_top
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let right: f32 = state
            .crop_right
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let bottom: f32 = state
            .crop_bottom
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let left: f32 = state
            .crop_left
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Cropped PDF",
            "cropped-margins.pdf",
            move |dest| {
                crop_margins(
                    &path,
                    &dest,
                    [left, bottom, right, top],
                    &PageApplyScope::All,
                )
                .map_err(|e| e.to_string())?;
                Ok("Applied margin crop to all pages.".to_owned())
            },
        );
    };

    let apply_box = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let target = match state.crop_box_kind.get_untracked() {
            PageBoxTarget::Media => PageBoxKind::Media,
            PageBoxTarget::Crop => PageBoxKind::Crop,
            PageBoxTarget::Bleed => PageBoxKind::Bleed,
            PageBoxTarget::Trim => PageBoxKind::Trim,
            PageBoxTarget::Art => PageBoxKind::Art,
        };
        let left: f32 = state
            .crop_left
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let bottom: f32 = state
            .crop_bottom
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let right: f32 = state
            .crop_right
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        let top: f32 = state
            .crop_top
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(18.0);
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Updated Page Box PDF",
            "page-boxes.pdf",
            move |dest| {
                let boxes = read_page_boxes(&path, 0).map_err(|e| e.to_string())?;
                let rect = [
                    boxes.media[0] + left,
                    boxes.media[1] + bottom,
                    boxes.media[2] - right,
                    boxes.media[3] - top,
                ];
                set_page_boxes(&path, &dest, target, rect, &PageApplyScope::All)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Updated {target:?} box across all pages."))
            },
        );
    };

    let apply_scale = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let paper = match state.crop_scale_preset.get_untracked() {
            ScalePaperChoice::Letter => PdfPaperSize::Letter,
            ScalePaperChoice::A4 => PdfPaperSize::A4,
            ScalePaperChoice::Legal => PdfPaperSize::Legal,
            ScalePaperChoice::A3 => PdfPaperSize::A3,
        };
        let (w, h) = paper.dimensions_or_a4();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Scaled PDF",
            "scaled-pages.pdf",
            move |dest| {
                scale_pages_to_size(&path, &dest, w, h, &PageApplyScope::All)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Scaled all pages to {w:.1} x {h:.1} pt."))
            },
        );
    };

    let auto_crop = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save Auto-Cropped PDF",
            "auto-cropped.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                auto_crop_to_content(&bytes, 12.0, &PageApplyScope::All).map_err(|e| e.to_string())
            },
            "Auto-cropped PDF saved",
        );
    };

    let box_seg = segmented().children(PageBoxTarget::ALL.into_iter().map(|b| {
        segment_owned(
            b.label().to_owned(),
            move || state.crop_box_kind.get() == b,
            move || state.crop_box_kind.set(b),
        )
    }));

    let scale_seg = segmented().children(ScalePaperChoice::ALL.into_iter().map(|p| {
        segment_owned(
            p.label().to_owned(),
            move || state.crop_scale_preset.get() == p,
            move || state.crop_scale_preset.set(p),
        )
    }));

    section_card(
        "Crop Margins, Page Boxes (Media/Crop/Bleed/Trim/Art) & Scale",
        view()
            .gap_3()
            .child(box_seg)
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(view().flex_1().child(labeled_field(
                        move || state.crop_top.get(),
                        move |v| state.crop_top.set(v),
                        "18".to_owned(),
                        "Top inset (pt)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.crop_right.get(),
                        move |v| state.crop_right.set(v),
                        "18".to_owned(),
                        "Right inset (pt)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.crop_bottom.get(),
                        move |v| state.crop_bottom.set(v),
                        "18".to_owned(),
                        "Bottom inset (pt)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.crop_left.get(),
                        move |v| state.crop_left.set(v),
                        "18".to_owned(),
                        "Left inset (pt)".to_owned(),
                    ))),
            )
            .child(scale_seg)
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Inspect Page Boxes", false, inspect_boxes))
                    .child(pill_button("Crop Margins...", true, apply_crop_margins))
                    .child(pill_button("Set Selected Box...", false, apply_box))
                    .child(pill_button("Scale to Paper Size...", false, apply_scale))
                    .child(pill_button("Auto-Crop to Content...", false, auto_crop)),
            ),
    )
}

fn panel_08_header_footer(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let apply_hf = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let opt = |s: String| {
            let trimmed = s.trim().to_owned();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let spec = HeaderFooterSpec {
            top_left: opt(state.hf_top_left.get_untracked()),
            top_center: opt(state.hf_top_center.get_untracked()),
            top_right: opt(state.hf_top_right.get_untracked()),
            bottom_left: opt(state.hf_bottom_left.get_untracked()),
            bottom_center: opt(state.hf_bottom_center.get_untracked()),
            bottom_right: opt(state.hf_bottom_right.get_untracked()),
            font_size_pt: 9.5,
            color_rgb: [0.2, 0.2, 0.2],
            opacity: 1.0,
            margin_pt: 24.0,
            scope: PageApplyScope::All,
        };
        let shrink = if state.hf_shrink.get_untracked() {
            HeaderFooterShrinkMode::ShrinkToFit
        } else {
            HeaderFooterShrinkMode::None
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save PDF with Headers & Footers",
            "headers-footers.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let ctx = TemplateContext {
                    title: path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    author: "EcclesiaPDF".to_owned(),
                    filename: path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    date: "2026-12-10".to_owned(),
                    time: String::new(),
                };
                apply_headers_footers_with_shrink(&bytes, &spec, &ctx, shrink)
                    .map_err(|e| e.to_string())
            },
            "Applied 6-zone headers & footers",
        );
    };

    let remove_hf = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save PDF without Headers & Footers",
            "no-headers.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                remove_ocg_overlays(&bytes, HEADER_FOOTER_OCG).map_err(|e| e.to_string())
            },
            "Removed header & footer overlays",
        );
    };

    section_card(
        "6-Zone Header & Footer Templates ({page}, {pages}, {date}, {filename})",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_top_left.get(),
                        move |v| state.hf_top_left.set(v),
                        "Top Left".to_owned(),
                        "Top Left".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_top_center.get(),
                        move |v| state.hf_top_center.set(v),
                        "Top Center".to_owned(),
                        "Top Center".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_top_right.get(),
                        move |v| state.hf_top_right.set(v),
                        "{date}".to_owned(),
                        "Top Right".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_bottom_left.get(),
                        move |v| state.hf_bottom_left.set(v),
                        "{filename}".to_owned(),
                        "Bottom Left".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_bottom_center.get(),
                        move |v| state.hf_bottom_center.set(v),
                        "Page {page} of {pages}".to_owned(),
                        "Bottom Center".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.hf_bottom_right.get(),
                        move |v| state.hf_bottom_right.set(v),
                        "Bottom Right".to_owned(),
                        "Bottom Right".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Shrink-to-Fit Content", state.hf_shrink))
                    .child(pill_button("Apply Header & Footer...", true, apply_hf))
                    .child(pill_button("Remove Existing...", false, remove_hf)),
            ),
    )
}

fn panel_09_watermark(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let apply_text_wm = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let text_val = state.wm_text.get_untracked();
        let angle_deg: f32 = state
            .wm_angle
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(45.0);
        let opacity = state
            .wm_opacity
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(0.28)
            .clamp(0.05, 1.0);
        let layer = if state.wm_behind.get_untracked() {
            WatermarkLayer::Background
        } else {
            WatermarkLayer::Foreground
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save Watermarked PDF",
            "watermarked.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let ctx = TemplateContext {
                    title: String::new(),
                    author: String::new(),
                    filename: path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    date: "2026-12-10".to_owned(),
                    time: String::new(),
                };
                let spec = WatermarkSpec {
                    content: WatermarkContent::Text {
                        text: text_val,
                        font_size_pt: 48.0,
                        color_rgb: [0.45, 0.45, 0.45],
                    },
                    opacity,
                    angle_deg,
                    scale: 1.0,
                    layer,
                    scope: PageApplyScope::All,
                };
                apply_watermark(&bytes, &spec, &ctx).map_err(|e| e.to_string())
            },
            "Applied text watermark",
        );
    };

    let apply_image_wm = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let angle_deg: f32 = state
            .wm_angle
            .get_untracked()
            .trim()
            .parse()
            .unwrap_or(45.0);
        let opacity = state
            .wm_opacity
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(0.28)
            .clamp(0.05, 1.0);
        let layer = if state.wm_behind.get_untracked() {
            WatermarkLayer::Background
        } else {
            WatermarkLayer::Foreground
        };
        let pick = pick_paths(
            OpenDialog::files()
                .title("Select Watermark Image (PNG/JPEG)")
                .filter(FileFilter::new(
                    t!("filter.images"),
                    ["png", "jpg", "jpeg", "webp"],
                )),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(img_path) = paths.into_iter().next() else {
                return;
            };
            save_generated_pdf(
                state,
                workspaces,
                "Save Image-Watermarked PDF",
                "image-watermarked.pdf",
                move || {
                    let pdf_bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let img_bytes = std::fs::read(&img_path).map_err(|e| e.to_string())?;
                    let hint = img_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "watermark.png".to_owned());
                    let ctx = TemplateContext {
                        title: String::new(),
                        author: String::new(),
                        filename: String::new(),
                        date: String::new(),
                        time: String::new(),
                    };
                    let spec = WatermarkSpec {
                        content: WatermarkContent::Image {
                            filename_hint: hint,
                            bytes: img_bytes,
                        },
                        opacity,
                        angle_deg,
                        scale: 0.5,
                        layer,
                        scope: PageApplyScope::All,
                    };
                    apply_watermark(&pdf_bytes, &spec, &ctx).map_err(|e| e.to_string())
                },
                "Applied image watermark",
            );
        });
    };

    let remove_wm = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save PDF without Watermark",
            "no-watermark.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                remove_ocg_overlays(&bytes, WATERMARK_OCG).map_err(|e| e.to_string())
            },
            "Removed watermark overlays",
        );
    };

    section_card(
        "Text & Image Watermark",
        view()
            .gap_3()
            .child(labeled_field(
                move || state.wm_text.get(),
                move |v| state.wm_text.set(v),
                "CONFIDENTIAL".to_owned(),
                "Watermark Text".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.wm_angle.get(),
                        move |v| state.wm_angle.set(v),
                        "45".to_owned(),
                        "Rotation Angle (deg)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.wm_opacity.get(),
                        move |v| state.wm_opacity.set(v),
                        "0.28".to_owned(),
                        "Opacity (0.05-1.0)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Place Behind Page", state.wm_behind))
                    .child(pill_button("Apply Text Watermark...", true, apply_text_wm))
                    .child(pill_button(
                        "Apply Image Watermark...",
                        false,
                        apply_image_wm,
                    ))
                    .child(pill_button("Remove Watermarks...", false, remove_wm)),
            ),
    )
}

fn panel_10_background(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let apply_color_bg = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let hex = state.bg_hex.get_untracked();
        let opacity = state
            .bg_opacity
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(1.0)
            .clamp(0.05, 1.0);
        let rgb = parse_hex_rgb(&hex).unwrap_or([1.0, 0.98, 0.92]);
        save_generated_pdf(
            state,
            workspaces,
            "Save PDF with Solid Background",
            "background-color.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let spec = BackgroundSpec {
                    content: BackgroundContent::SolidColor(rgb),
                    opacity,
                    scale: 1.0,
                    scope: PageApplyScope::All,
                };
                apply_background(&bytes, &spec).map_err(|e| e.to_string())
            },
            "Applied solid color page background",
        );
    };

    let apply_image_bg = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let opacity = state
            .bg_opacity
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(0.35)
            .clamp(0.05, 1.0);
        let pick = pick_paths(
            OpenDialog::files()
                .title("Select Background Image (PNG/JPEG)")
                .filter(FileFilter::new(
                    t!("filter.images"),
                    ["png", "jpg", "jpeg", "webp"],
                )),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(img_path) = paths.into_iter().next() else {
                return;
            };
            save_generated_pdf(
                state,
                workspaces,
                "Save PDF with Image Background",
                "background-image.pdf",
                move || {
                    let pdf_bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let img_bytes = std::fs::read(&img_path).map_err(|e| e.to_string())?;
                    let hint = img_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "background.png".to_owned());
                    let spec = BackgroundSpec {
                        content: BackgroundContent::Image {
                            filename_hint: hint,
                            bytes: img_bytes,
                        },
                        opacity,
                        scale: 1.0,
                        scope: PageApplyScope::All,
                    };
                    apply_background(&pdf_bytes, &spec).map_err(|e| e.to_string())
                },
                "Applied image page background",
            );
        });
    };

    let remove_bg = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_generated_pdf(
            state,
            workspaces,
            "Save PDF without Background",
            "no-background.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                remove_background(&bytes).map_err(|e| e.to_string())
            },
            "Removed page background",
        );
    };

    section_card(
        "Solid Color & Image Page Background",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.bg_hex.get(),
                        move |v| state.bg_hex.set(v),
                        "#FFFBEB".to_owned(),
                        "Background Hex Color".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.bg_opacity.get(),
                        move |v| state.bg_opacity.set(v),
                        "1.0".to_owned(),
                        "Opacity (0.05-1.0)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        "Apply Color Background...",
                        true,
                        apply_color_bg,
                    ))
                    .child(pill_button(
                        "Apply Image Background...",
                        false,
                        apply_image_bg,
                    ))
                    .child(pill_button("Remove Background...", false, remove_bg)),
            ),
    )
}

fn panel_11_bates(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let build_cfg = move || BatesConfig {
        prefix: state.bates_prefix.get_untracked(),
        suffix: state.bates_suffix.get_untracked(),
        digits: state
            .bates_digits
            .get_untracked()
            .trim()
            .parse::<usize>()
            .unwrap_or(6)
            .clamp(3, 12),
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

    let apply_single = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let cfg = build_cfg();
        save_generated_pdf(
            state,
            workspaces,
            "Save Bates-Numbered PDF",
            "bates-numbered.pdf",
            move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                apply_bates_to_pdf(&bytes, &cfg)
                    .map(|out| out.bytes)
                    .map_err(|e| e.to_string())
            },
            "Applied Bates numbering",
        );
    };

    let apply_batch = move || {
        let cfg = build_cfg();
        let pick_files = pick_paths(
            OpenDialog::files()
                .title("Select Multiple PDFs for Continuous Batch Bates Numbering")
                .multiple(true)
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"])),
        );
        spawn(async move {
            let Ok(Some(files)) = pick_files.await else {
                return;
            };
            if files.is_empty() {
                return;
            }
            let Ok(Some(dirs)) =
                pick_paths(OpenDialog::folders().title("Select Output Folder for Batch Bates"))
                    .await
            else {
                return;
            };
            let Some(out_dir) = dirs.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || {
                apply_batch_bates(&files, &out_dir, &cfg).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(rep)) => state.set_ok(format!(
                    "Batch Bates stamped {} pages across {} files ({} -> {}).",
                    rep.total_pages_stamped,
                    rep.entries.len(),
                    rep.first_label.unwrap_or_default(),
                    rep.last_label.unwrap_or_default()
                )),
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let remove_bates_action = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF without Bates Stamps",
            "no-bates.pdf",
            move |dest| {
                remove_bates(&path, &dest).map_err(|e| e.to_string())?;
                Ok("Removed Bates stamps from PDF.".to_owned())
            },
        );
    };

    section_card(
        "Legal Bates Numbering (Single & Multi-File Batch)",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(view().flex_1().child(labeled_field(
                        move || state.bates_prefix.get(),
                        move |v| state.bates_prefix.set(v),
                        "DOC-".to_owned(),
                        "Prefix".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.bates_suffix.get(),
                        move |v| state.bates_suffix.set(v),
                        "".to_owned(),
                        "Suffix".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.bates_start.get(),
                        move |v| state.bates_start.set(v),
                        "1".to_owned(),
                        "Start Number".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.bates_digits.get(),
                        move |v| state.bates_digits.set(v),
                        "6".to_owned(),
                        "Digits (3-12)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Stamp Active PDF...", true, apply_single))
                    .child(pill_button(
                        "Batch Stamp Multiple PDFs...",
                        false,
                        apply_batch,
                    ))
                    .child(pill_button(
                        "Remove Bates Stamps...",
                        false,
                        remove_bates_action,
                    )),
            ),
    )
}

fn panel_12_attachments(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let list_action = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            match blocking(move || list_attachments(&path).map_err(|e| e.to_string())).await {
                Ok(Ok(entries)) => {
                    let msg = if entries.is_empty() {
                        "No embedded attachments in active PDF.".to_owned()
                    } else {
                        entries
                            .iter()
                            .map(|e| format!("{} ({} bytes)", e.name, e.size_bytes))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.attach_summary.set(msg);
                    state.set_ok(format!("Found {} embedded attachments.", entries.len()));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let add_action = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let pick = pick_paths(OpenDialog::files().title("Choose File to Attach to PDF"));
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(file_path) = paths.into_iter().next() else {
                return;
            };
            save_pdf_via_writer(
                state,
                workspaces,
                "Save PDF with Attachment",
                "with-attachment.pdf",
                move |dest| {
                    add_attachment(&path, &file_path, "Attached via EcclesiaPDF", &dest)
                        .map_err(|e| e.to_string())?;
                    Ok(format!("Attached '{}' to PDF.", file_path.display()))
                },
            );
        });
    };

    let extract_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let pick = pick_paths(OpenDialog::folders().title("Select Folder to Extract Attachment"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            let Some(out_dir) = dirs.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || -> Result<String, String> {
                let entries = list_attachments(&path).map_err(|e| e.to_string())?;
                let first = entries
                    .first()
                    .ok_or_else(|| "No embedded attachments to extract.".to_owned())?;
                let dest = out_dir.join(&first.name);
                extract_attachment(&path, &first.name, &dest).map_err(|e| e.to_string())?;
                Ok(format!("Extracted '{}' to {}", first.name, dest.display()))
            })
            .await
            {
                Ok(Ok(msg)) => state.set_ok(msg),
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let remove_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF after Removing First Attachment",
            "attachment-removed.pdf",
            move |dest| {
                let entries = list_attachments(&path).map_err(|e| e.to_string())?;
                let first = entries
                    .first()
                    .ok_or_else(|| "No embedded attachments to remove.".to_owned())?;
                remove_attachment(&path, &first.name, &dest).map_err(|e| e.to_string())?;
                Ok(format!("Removed attachment '{}'.", first.name))
            },
        );
    };

    let open_mgr = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::Attachments);
        }
    };

    section_card(
        "Embedded File Attachments Manager",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("List Attachments", false, list_action))
                    .child(pill_button("Attach File...", true, add_action))
                    .child(pill_button("Extract First...", false, extract_first))
                    .child(pill_button("Remove First...", false, remove_first))
                    .child(pill_button("Open Attachments Drawer", false, open_mgr)),
            )
            .child(report_box(move || {
                let s = state.attach_summary.get();
                if s.is_empty() {
                    "Click 'List Attachments' to inspect embedded files inside the active PDF."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_13_article_threads(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let list_threads = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            match blocking(move || list_article_threads(&path).map_err(|e| e.to_string())).await {
                Ok(Ok(threads)) => {
                    let summary = if threads.is_empty() {
                        "No /Threads article threads found in document.".to_owned()
                    } else {
                        threads
                            .iter()
                            .map(|t| {
                                format!(
                                    "#{} '{}' by {} ({} beads)",
                                    t.index + 1,
                                    t.title,
                                    t.author,
                                    t.beads.len()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.threads_summary.set(summary);
                    state.set_ok(format!("Found {} article threads.", threads.len()));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let create_thread = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let title = state.thread_title.get_untracked();
        let author = state.thread_author.get_untracked();
        let beads = vec![
            ArticleBead {
                page,
                rect: [48.0, 60.0, 296.0, 740.0],
            },
            ArticleBead {
                page,
                rect: [316.0, 60.0, 564.0, 740.0],
            },
        ];
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Article Thread",
            "article-threads.pdf",
            move |dest| {
                create_article_thread(&path, &title, &author, "Reading Flow", &beads, &dest)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Created 2-column article thread '{title}' on page {}.",
                    page + 1
                ))
            },
        );
    };

    let delete_first = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF after Deleting Thread #1",
            "thread-deleted.pdf",
            move |dest| {
                delete_article_thread(&path, 0, &dest).map_err(|e| e.to_string())?;
                Ok("Deleted article thread #1.".to_owned())
            },
        );
    };

    section_card(
        "Article Threads & Reading Flow Beads (/Threads)",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.thread_title.get(),
                        move |v| state.thread_title.set(v),
                        "Main Article".to_owned(),
                        "Thread Title".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.thread_author.get(),
                        move |v| state.thread_author.set(v),
                        "Author".to_owned(),
                        "Author".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("List Article Threads", false, list_threads))
                    .child(pill_button("Create 2-Column Thread...", true, create_thread))
                    .child(pill_button("Delete First Thread...", false, delete_first)),
            )
            .child(report_box(move || {
                let s = state.threads_summary.get();
                if s.is_empty() {
                    "Inspect existing ISO 32000 article threads or create a new two-column reading flow on the active page."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

// =============================================================================
// Category C: Organize & Scan/OCR (Tools 14..=16)
// =============================================================================

fn panel_14_organize_pages(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let open_org = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::PageOrganizer);
        }
    };

    let split_by_mb = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let max_mb = state
            .split_max_mb
            .get_untracked()
            .trim()
            .parse::<f64>()
            .unwrap_or(5.0)
            .clamp(0.1, 500.0);
        let max_bytes = (max_mb * 1024.0 * 1024.0) as usize;
        let pick = pick_paths(OpenDialog::folders().title("Select Output Folder for Split PDFs"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            let Some(out_dir) = dirs.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || {
                split_pdf_by_max_bytes(&path, &out_dir, max_bytes).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(parts)) => state.set_ok(format!(
                    "Split PDF into {} parts (<= {max_mb:.1} MB each).",
                    parts.len()
                )),
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let replace_pages_action = move || {
        let Some(target_pdf) = active_pdf_or_err(state, panes) else {
            return;
        };
        let start_0based = state
            .replace_start_page
            .get_untracked()
            .trim()
            .parse::<usize>()
            .unwrap_or(1)
            .saturating_sub(1);
        let pick = pick_paths(
            OpenDialog::files()
                .title("Select Replacement Source PDF")
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"])),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(source_pdf) = paths.into_iter().next() else {
                return;
            };
            save_pdf_via_writer(
                state,
                workspaces,
                "Save PDF with Replaced Pages",
                "replaced-pages.pdf",
                move |dest| {
                    let src_doc =
                        ecclesia_mupdf::Document::open(&source_pdf).map_err(|e| e.to_string())?;
                    let src_count = src_doc.page_count().map_err(|e| e.to_string())?;
                    let src_pages: Vec<usize> = (0..src_count).collect();
                    replace_pages(&target_pdf, &source_pdf, start_0based, &src_pages, &dest)
                        .map_err(|e| e.to_string())?;
                    Ok(format!(
                        "Replaced {src_count} page(s) starting at page {}.",
                        start_0based + 1
                    ))
                },
            );
        });
    };

    section_card(
        "Organize Pages, Replace Pages & Split by File Size (MB)",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.split_max_mb.get(),
                        move |v| state.split_max_mb.set(v),
                        "5".to_owned(),
                        "Split max file size (MB)".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.replace_start_page.get(),
                        move |v| state.replace_start_page.set(v),
                        "1".to_owned(),
                        "Replace starting at page (1-based)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        t!("pro_tools.hub.open_workspace"),
                        true,
                        open_org,
                    ))
                    .child(pill_button("Split by MB...", false, split_by_mb))
                    .child(pill_button(
                        "Replace Pages from PDF...",
                        false,
                        replace_pages_action,
                    )),
            ),
    )
}

fn panel_15_enhance_scans(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let run_enhance = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let opts = ScanEnhanceOptions {
            auto_deskew: state.scan_deskew.get_untracked(),
            despeckle: state.scan_despeckle.get_untracked(),
            background_cleanup: state.scan_cleanup.get_untracked(),
            adaptive_contrast: state.scan_contrast.get_untracked(),
            remove_shadows: state.scan_shadows.get_untracked(),
            auto_crop_edges: true,
            render_dpi: 150.0,
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Enhanced Scanned PDF",
            "enhanced-scan.pdf",
            move |dest| {
                let rep = enhance_scanned_pdf(&path, &dest, &opts).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Enhanced {} pages (avg skew {:.2} deg, {} KB).",
                    rep.pages_processed,
                    rep.average_skew_deg,
                    rep.output_bytes / 1024
                ))
            },
        );
    };

    section_card(
        "Pure-Rust Scan Enhancement Pipeline",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Auto-Deskew", state.scan_deskew))
                    .child(toggle_chip("3x3 Despeckle", state.scan_despeckle))
                    .child(toggle_chip("Background Whitening", state.scan_cleanup))
                    .child(toggle_chip("Remove Shadows", state.scan_shadows))
                    .child(toggle_chip("Adaptive Contrast", state.scan_contrast)),
            )
            .child(view().flex_row().gap_2().child(pill_button(
                "Enhance Scanned PDF...",
                true,
                run_enhance,
            ))),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrWinAvailability {
    Ready,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrStatusDotTone {
    Ready,
    Pending,
    Unavailable,
}

fn ocr_panel_dot_color(tone: OcrStatusDotTone) -> AdaptiveColor {
    match tone {
        OcrStatusDotTone::Ready => AdaptiveColor {
            light: Hsla::from(rgb(0x10_B981)),
            dark: Hsla::from(rgb(0x34_D399)),
        },
        OcrStatusDotTone::Pending => theme().muted_foreground,
        OcrStatusDotTone::Unavailable => AdaptiveColor {
            light: Hsla::from(rgb(0xD9_7706)),
            dark: Hsla::from(rgb(0xFB_BF24)),
        },
    }
}

fn validate_tesseract_off_thread(picked: &Path) -> Result<TesseractStatus, String> {
    if resolve_tesseract_in_path(picked).is_none() {
        return Err(format!(
            "No tesseract executable found in '{}'. Select the folder containing tesseract.exe (or pick tesseract.exe directly).",
            picked.display()
        ));
    }
    let status = discover_tesseract(Some(picked), None);
    if !status.available {
        return Err(format!(
            "Found Tesseract in '{}', but running --version failed (check companion DLLs).",
            picked.display()
        ));
    }
    Ok(status)
}

fn panel_16_recognize_text(
    state: AllToolsUiState,
    panes: Panes,
    _workspaces: Workspaces,
    live: Live,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let tess_probe: Signal<Option<TesseractStatus>> = signal(None);
    let win_ocr_probe: Signal<Option<OcrWinAvailability>> = signal(if cfg!(windows) {
        None
    } else {
        Some(OcrWinAvailability::Unavailable)
    });
    let probing = signal(false);

    let refresh_probe = move || {
        if probing.get_untracked() {
            return;
        }
        probing.set(true);
        let custom = configured_tesseract_path(live);
        let managed = managed_tesseract_dir();
        spawn(async move {
            let res = blocking(move || {
                let tess = discover_tesseract(custom.as_deref(), Some(&managed));
                let win = if cfg!(windows) {
                    if tess.available || WindowsOcrEngine::new().is_available() {
                        OcrWinAvailability::Ready
                    } else {
                        OcrWinAvailability::Unavailable
                    }
                } else {
                    OcrWinAvailability::Unavailable
                };
                (tess, win)
            })
            .await;
            if let Ok((tess, win)) = res {
                let _ = tess_probe.try_set(Some(tess));
                let _ = win_ocr_probe.try_set(Some(win));
            }
            let _ = probing.try_set(false);
        });
    };

    // Probe OCR engines off-thread on panel open without blocking the UI thread.
    refresh_probe();

    let download_tesseract = move || {
        let managed = managed_tesseract_dir();
        state.set_working();
        spawn(async move {
            let res = blocking(move || {
                download_portable_tesseract(DEFAULT_TESSERACT_ZIP_URL, &managed)
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(info)) => {
                    let msg = format_tesseract_status(&info);
                    let _ = tess_probe.try_set(Some(info));
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(format!("Tesseract download failed: {err}")),
                Err(err) => state.set_err(format!("Tesseract download failed: {err}")),
            }
        });
    };

    let locate_tesseract_folder = move || {
        let pick =
            pick_paths(OpenDialog::folders().title("Select Folder Containing tesseract.exe"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            let Some(dir) = dirs.into_iter().next() else {
                return;
            };
            state.set_working();
            let probe_dir = dir.clone();
            match blocking(move || validate_tesseract_off_thread(&probe_dir)).await {
                Ok(Ok(info)) => {
                    let stored = dir.to_string_lossy().into_owned();
                    live.change(|s| s.set_text(OCR_TESSERACT_PATH_KEY, Some(&stored)));
                    let msg = format_tesseract_status(&info);
                    let _ = tess_probe.try_set(Some(info));
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let pick_tesseract_exe = move || {
        let dialog = OpenDialog::files()
            .title("Select tesseract.exe")
            .filter(FileFilter::new("Executable", ["exe"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(files)) = pick.await else {
                return;
            };
            let Some(file) = files.into_iter().next() else {
                return;
            };
            state.set_working();
            let probe_file = file.clone();
            match blocking(move || validate_tesseract_off_thread(&probe_file)).await {
                Ok(Ok(info)) => {
                    let stored = file.to_string_lossy().into_owned();
                    live.change(|s| s.set_text(OCR_TESSERACT_PATH_KEY, Some(&stored)));
                    let msg = format_tesseract_status(&info);
                    let _ = tess_probe.try_set(Some(info));
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let clear_custom_tesseract = move || {
        live.change(|s| s.set_text(OCR_TESSERACT_PATH_KEY, None));
        refresh_probe();
        state.set_ok("Cleared custom Tesseract path; reverted to automatic detection.");
    };

    let download_lang_pack = move || {
        let lang = state.ocr_lang.get_untracked();
        let custom = configured_tesseract_path(live);
        let managed = managed_tesseract_dir();
        let cached_dir =
            tess_probe.with_untracked(|p| p.as_ref().and_then(|i| i.tessdata_dir.clone()));
        state.set_working();
        spawn(async move {
            let res = blocking(move || {
                let tessdata_dir = cached_dir.unwrap_or_else(|| {
                    discover_tesseract(custom.as_deref(), Some(&managed))
                        .tessdata_dir
                        .unwrap_or_else(|| managed.join("tessdata"))
                });
                download_tessdata_language(&lang, &tessdata_dir).map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(path)) => {
                    state.set_ok(format!(
                        "Downloaded OCR language model to {}",
                        path.display()
                    ));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let launch_ocr = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::OcrDocument);
        }
    };

    let review_suspects = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let mode = if state.ocr_editable_mode.get_untracked() {
            OcrMode::EditableText
        } else {
            OcrMode::SearchableImage
        };
        let thresh = state
            .ocr_conf_threshold
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(80.0)
            .clamp(10.0, 100.0)
            / 100.0;
        state.set_working();
        spawn(async move {
            match blocking(move || {
                OcrReviewSession::from_pdf_text(&path, mode, thresh).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(session)) => {
                    let count = session.suspects.len();
                    let summary = if count == 0 {
                        "Zero low-confidence OCR suspects detected in active PDF.".to_owned()
                    } else {
                        session
                            .suspects
                            .iter()
                            .take(15)
                            .map(|s| {
                                format!(
                                    "p.{}: '{}' (conf {:.0}%) -> '{}'",
                                    s.page + 1,
                                    s.raw_word,
                                    s.confidence * 100.0,
                                    s.suggestion
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.ocr_suspects_summary.set(summary);
                    state.set_ok(format!("Reviewed OCR suspects: {count} flagged."));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let batch_folder = move || {
        let lang = state.ocr_lang.get_untracked();
        let mode = if state.ocr_editable_mode.get_untracked() {
            OcrMode::EditableText
        } else {
            OcrMode::SearchableImage
        };
        let custom_tess = configured_tesseract_path(live);
        let managed_dir = managed_tesseract_dir();
        let pick_in =
            pick_paths(OpenDialog::folders().title("Select Input Folder of PDFs for OCR"));
        spawn(async move {
            let Ok(Some(in_dirs)) = pick_in.await else {
                return;
            };
            let Some(in_dir) = in_dirs.into_iter().next() else {
                return;
            };
            let Ok(Some(out_dirs)) =
                pick_paths(OpenDialog::folders().title("Select Output Folder for Batch OCR")).await
            else {
                return;
            };
            let Some(out_dir) = out_dirs.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || -> Result<String, String> {
                let mut job = BatchOcrJob::from_folder(&in_dir, &out_dir, mode, &lang)
                    .map_err(|e| e.to_string())?;
                let summary = job.run_discovered(custom_tess.as_deref(), Some(&managed_dir));
                Ok(format!(
                    "Batch OCR complete: {}/{} succeeded, {} failed ({} pages, {} words).",
                    summary.succeeded,
                    summary.total,
                    summary.failed,
                    summary.total_pages_ocrd,
                    summary.total_words
                ))
            })
            .await
            {
                Ok(Ok(msg)) => state.set_ok(msg),
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    view()
        .w_full()
        .gap_4()
        .child(section_card(
            "OCR Engine Status & Optional Tesseract Setup",
            dynamic(move || {
                let probe = tess_probe.get();
                let win = win_ocr_probe.get();
                let has_custom = configured_tesseract_path(live).is_some();

                let tess_available = probe.as_ref().is_some_and(|info| info.available);
                let win_ready = matches!(win, Some(OcrWinAvailability::Ready));

                let (tone, headline, detail) = match probe {
                    None if cfg!(windows) => (
                        OcrStatusDotTone::Ready,
                        t!("ocr.status.windows_ready"),
                        t!("ocr.status.checking_detail"),
                    ),
                    None => (
                        OcrStatusDotTone::Pending,
                        t!("ocr.status.checking"),
                        t!("ocr.status.checking_detail"),
                    ),
                    Some(ref info) if info.available => {
                        let exe = info
                            .executable
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "tesseract".to_owned());
                        let ver = info.version.as_deref().unwrap_or("Tesseract OCR");
                        (
                            OcrStatusDotTone::Ready,
                            t!("ocr.status.tesseract_ready", source = info.source.label()),
                            format!("{ver} [{exe}]"),
                        )
                    }
                    Some(_) if win_ready => (
                        OcrStatusDotTone::Ready,
                        t!("ocr.status.windows_ready"),
                        t!("ocr.status.windows_detail"),
                    ),
                    Some(_) => (
                        OcrStatusDotTone::Unavailable,
                        t!("ocr.status.not_detected"),
                        t!("ocr.status.not_detected_detail"),
                    ),
                };

                let refresh_btn = button()
                    .accessibility_label(t!("ocr.status.refresh"))
                    .disabled(move || probing.get())
                    .busy(move || probing.get())
                    .style_when(move || probing.get(), |s| s.opacity(0.45))
                    .on_press(refresh_probe)
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(move || theme().accent))
                    .child(
                        text(move || {
                            if probing.get() {
                                t!("ocr.status.refreshing")
                            } else {
                                t!("ocr.status.refresh")
                            }
                        })
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                    );

                let status_card = view()
                    .w_full()
                    .p_2p5()
                    .gap_1p5()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().secondary)
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        view()
                                            .w(px(8.0))
                                            .h(px(8.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(move || ocr_panel_dot_color(tone)),
                                    )
                                    .child(
                                        text(headline)
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || theme().foreground),
                                    ),
                            )
                            .child(refresh_btn),
                    )
                    .child(
                        text(detail)
                            .text_size(px(11.5))
                            .text_color(move || theme().muted_foreground),
                    );

                let highlight_download = !tess_available && !win_ready && probe.is_some();
                let mut row = view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        if tess_available {
                            "Re-download Portable Tesseract (GitHub)"
                        } else {
                            "Download Tesseract OCR (GitHub)"
                        },
                        highlight_download,
                        download_tesseract,
                    ))
                    .child(pill_button(
                        "Locate Folder with tesseract.exe...",
                        false,
                        locate_tesseract_folder,
                    ))
                    .child(pill_button(
                        "Pick tesseract.exe...",
                        false,
                        pick_tesseract_exe,
                    ))
                    .child(pill_button(
                        "Download Language Pack",
                        false,
                        download_lang_pack,
                    ));
                if has_custom {
                    row = row.child(pill_button(
                        "Reset Custom Path",
                        false,
                        clear_custom_tesseract,
                    ));
                }
                view()
                    .w_full()
                    .gap_2p5()
                    .child(status_card)
                    .child(row)
                    .into_element()
            }),
        ))
        .child(section_card(
            "Recognize Text (OCR), Suspect Reviewer & Batch Queue",
            view()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .gap_3()
                        .child(view().flex_1().child(labeled_field(
                            move || state.ocr_lang.get(),
                            move |v| state.ocr_lang.set(v),
                            "eng".to_owned(),
                            "OCR Language Code".to_owned(),
                        )))
                        .child(view().flex_1().child(labeled_field(
                            move || state.ocr_conf_threshold.get(),
                            move |v| state.ocr_conf_threshold.set(v),
                            "80".to_owned(),
                            "Suspect confidence threshold (%)".to_owned(),
                        ))),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(toggle_chip("Editable Text Mode", state.ocr_editable_mode))
                        .child(pill_button("Run OCR on Active PDF", true, launch_ocr))
                        .child(pill_button("Scan OCR Suspects", false, review_suspects))
                        .child(pill_button("Batch OCR Folder...", false, batch_folder)),
                )
                .child(report_box(move || {
                    let s = state.ocr_suspects_summary.get();
                    if s.is_empty() {
                        "Run OCR, scan for suspect words, or batch-process an entire folder of scanned PDFs."
                            .to_owned()
                    } else {
                        s
                    }
                })),
        ))
}

// =============================================================================
// Category D: Forms & Signatures (Tools 17..=21)
// =============================================================================

fn panel_17_fill_sign(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let apply_mark = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let text_val = state.fill_sign_text.get_untracked();
        let (x, y) = parse_xy_csv(&state.fill_sign_xy.get_untracked()).unwrap_or((120.0, 120.0));
        let flatten = state.fill_sign_flatten.get_untracked();
        let (stamp, w, h) = match state.fill_sign_kind.get_untracked() {
            FillSignMarkChoice::Text => (FillSignStamp::Text(text_val), 180.0, 22.0),
            FillSignMarkChoice::Checkmark => (FillSignStamp::Checkmark, 20.0, 20.0),
            FillSignMarkChoice::Cross => (FillSignStamp::Cross, 20.0, 20.0),
            FillSignMarkChoice::Circle => (FillSignStamp::Circle, 24.0, 24.0),
            FillSignMarkChoice::Line => (FillSignStamp::Line, 120.0, 10.0),
            FillSignMarkChoice::Dot => (FillSignStamp::Dot, 12.0, 12.0),
            FillSignMarkChoice::Initials => (FillSignStamp::Initials(text_val), 60.0, 24.0),
            FillSignMarkChoice::Signature => (
                FillSignStamp::Signature {
                    label: text_val,
                    strokes: Vec::new(),
                },
                180.0,
                40.0,
            ),
        };
        let mark = PlacedFillSignMark {
            page,
            rect: PageRect {
                x0: x,
                y0: y,
                x1: x + w,
                y1: y + h,
            },
            stamp,
            color_rgb: [0.08, 0.14, 0.35],
            font_size_pt: 12.0,
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Filled & Signed PDF",
            "filled-signed.pdf",
            move |dest| {
                let count = apply_fill_sign_marks(&path, &dest, &[mark], flatten)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Applied {count} Fill & Sign mark(s) on page {}.",
                    page + 1
                ))
            },
        );
    };

    let open_forms = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::FormsPanel);
        }
    };

    let kinds =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(FillSignMarkChoice::ALL.into_iter().map(|kind| {
                button()
                    .accessibility_label(kind.label())
                    .on_press(move || state.fill_sign_kind.set(kind))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.fill_sign_kind.get() == kind {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.fill_sign_kind.get() == kind {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(kind.label())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if state.fill_sign_kind.get() == kind {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    section_card(
        "Quick Fill & Sign Marks (Flat or Annotation-Backed)",
        view()
            .gap_3()
            .child(kinds)
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.fill_sign_text.get(),
                        move |v| state.fill_sign_text.set(v),
                        "Text / Initials / Signature".to_owned(),
                        "Mark Text".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.fill_sign_xy.get(),
                        move |v| state.fill_sign_xy.set(v),
                        "120,120".to_owned(),
                        "Position (x,y top-down pt)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Flatten Into Page", state.fill_sign_flatten))
                    .child(pill_button("Place Mark & Save PDF...", true, apply_mark))
                    .child(pill_button(
                        "Open Interactive Forms Workspace",
                        false,
                        open_forms,
                    )),
            ),
    )
}

fn panel_18_prepare_form(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let auto_detect_and_write = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Prepared AcroForm PDF",
            "prepared-form.pdf",
            move |dest| {
                let mut fields = auto_detect_form_fields(&path, page).map_err(|e| e.to_string())?;
                if fields.is_empty() {
                    return Err(format!(
                        "No blank underscore/checkbox fields auto-detected on page {}. Use 'Add Custom Field' below.",
                        page + 1
                    ));
                }
                reorder_tab_order(&mut fields);
                let written =
                    write_prepared_form_fields(&path, &dest, &fields).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Auto-detected and wrote {written} AcroForm widget(s) on page {}.",
                    page + 1
                ))
            },
        );
    };

    let preview_detect = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        state.set_working();
        spawn(async move {
            match blocking(move || auto_detect_form_fields(&path, page).map_err(|e| e.to_string()))
                .await
            {
                Ok(Ok(fields)) => {
                    let msg = if fields.is_empty() {
                        format!("Page {}: 0 auto-detected blank form fields.", page + 1)
                    } else {
                        fields
                            .iter()
                            .map(|f| format!("{} ({:?}) tab={}", f.name, f.kind, f.tab_order))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.form_drafts_summary.set(msg);
                    state.set_ok(format!(
                        "Auto-detected {} candidate fields on page {}.",
                        fields.len(),
                        page + 1
                    ));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let add_custom_field = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let name = state.form_field_name.get_untracked();
        let kind = match state.form_field_kind.get_untracked() {
            FormFieldKindChoice::Text => FormFieldKindDraft::Text,
            FormFieldKindChoice::CheckBox => FormFieldKindDraft::CheckBox,
            FormFieldKindChoice::Radio => FormFieldKindDraft::Radio,
            FormFieldKindChoice::Dropdown => FormFieldKindDraft::Dropdown,
            FormFieldKindChoice::ListBox => FormFieldKindDraft::ListBox,
            FormFieldKindChoice::Button => FormFieldKindDraft::Button,
            FormFieldKindChoice::Date => FormFieldKindDraft::Date,
            FormFieldKindChoice::Signature => FormFieldKindDraft::Signature,
        };
        let raw = parse_rect_csv(&state.form_field_rect.get_untracked())
            .unwrap_or([72.0, 120.0, 320.0, 144.0]);
        let draft = FormFieldDraft {
            name: name.clone(),
            kind,
            page,
            rect: PageRect {
                x0: raw[0],
                y0: raw[1],
                x1: raw[2],
                y1: raw[3],
            },
            tooltip: name.clone(),
            required: false,
            read_only: false,
            default_value: String::new(),
            options: Vec::new(),
            calculation_expr: None,
            tab_order: 0,
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with New AcroForm Widget",
            "form-field-added.pdf",
            move |dest| {
                let count = write_prepared_form_fields(&path, &dest, &[draft])
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Wrote {count} AcroForm widget '{name}' on page {}.",
                    page + 1
                ))
            },
        );
    };

    let open_forms = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::FormsPanel);
        }
    };

    let kinds =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(FormFieldKindChoice::ALL.into_iter().map(|kind| {
                button()
                    .accessibility_label(kind.label())
                    .on_press(move || state.form_field_kind.set(kind))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.form_field_kind.get() == kind {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.form_field_kind.get() == kind {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(kind.label())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if state.form_field_kind.get() == kind {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    section_card(
        "Prepare AcroForm Fields & Auto-Detection",
        view()
            .gap_3()
            .child(kinds)
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.form_field_name.get(),
                        move |v| state.form_field_name.set(v),
                        "FieldName".to_owned(),
                        "Field Name".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.form_field_rect.get(),
                        move |v| state.form_field_rect.set(v),
                        "72,120,320,144".to_owned(),
                        "Rect (x0,y0,x1,y1 pt)".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Preview Auto-Detect", false, preview_detect))
                    .child(pill_button(
                        "Auto-Detect & Write Form...",
                        true,
                        auto_detect_and_write,
                    ))
                    .child(pill_button("Add Custom Field...", false, add_custom_field))
                    .child(pill_button("Open Forms Workspace", false, open_forms)),
            )
            .child(report_box(move || {
                let s = state.form_drafts_summary.get();
                if s.is_empty() {
                    "Auto-detect blank underscores/checkboxes on the active page or add custom AcroForm widgets."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_19_form_data(
    state: AllToolsUiState,
    panes: Panes,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let open_forms = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::FormsPanel);
        }
    };

    let merge_to_csv = move || {
        let pick = pick_paths(
            OpenDialog::files()
                .title("Select Filled Form PDFs to Merge into One CSV Spreadsheet")
                .multiple(true)
                .filter(FileFilter::new(t!("filter.pdf"), ["pdf"])),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let save = SaveDialog::new()
                .title("Save Merged Form Data CSV")
                .file_name("merged-form-data.csv")
                .filter(FileFilter::new("CSV Spreadsheet", ["csv"]));
            let Ok(Some(dest)) = pick_save_path(save).await else {
                return;
            };
            state.set_working();
            let count = paths.len();
            match blocking(move || -> Result<String, String> {
                let csv = merge_form_pdfs_to_csv(&paths).map_err(|e| e.to_string())?;
                write_atomically(&dest, csv.as_bytes()).map_err(|e| e.to_string())?;
                Ok(csv)
            })
            .await
            {
                Ok(Ok(csv)) => {
                    let preview: String = csv.lines().take(8).collect::<Vec<_>>().join("\n");
                    state.form_data_summary.set(preview);
                    state.set_ok(format!("Merged form fields from {count} PDFs into CSV."));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    section_card(
        "Import / Export FDF, XFDF, CSV, JSON & Batch Merge to CSV",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Batch Merge Filled PDFs to CSV...", true, merge_to_csv))
                    .child(pill_button("Open Forms & Profiles Exchange", false, open_forms)),
            )
            .child(report_box(move || {
                let s = state.form_data_summary.get();
                if s.is_empty() {
                    "Merge form values from multiple filled PDFs into one CSV spreadsheet, or open the interactive Forms & Profiles panel for FDF/XFDF/JSON exchange."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_20_certificates(
    state: AllToolsUiState,
    panes: Panes,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let create_id = move || {
        let cn = state.cert_cn.get_untracked();
        let org = state.cert_org.get_untracked();
        let passphrase = state.cert_password.get_untracked();
        let store_dir = digital_id_store_dir();
        let spec = SelfSignedIdSpec {
            common_name: if cn.trim().is_empty() {
                "EcclesiaPDF Signer".to_owned()
            } else {
                cn
            },
            organization: (!org.trim().is_empty()).then_some(org),
            passphrase,
            ..SelfSignedIdSpec::default()
        };
        state.set_working();
        spawn(async move {
            match blocking(move || {
                create_self_signed_digital_id(&store_dir, &spec).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(summary)) => {
                    let msg = format!(
                        "Created Digital ID: CN='{}' ({}) SHA-256: {}",
                        summary.common_name, summary.key_algorithm, summary.sha256_fingerprint
                    );
                    state.cert_summary.set(msg.clone());
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let list_ids = move || {
        let store_dir = digital_id_store_dir();
        state.set_working();
        spawn(async move {
            match blocking(move || list_saved_digital_ids(&store_dir).map_err(|e| e.to_string()))
                .await
            {
                Ok(Ok(ids)) => {
                    let text = if ids.is_empty() {
                        "No saved local Digital IDs yet. Create one above.".to_owned()
                    } else {
                        ids.iter()
                            .map(|id| {
                                format!(
                                    "{} ({}) | {}",
                                    id.common_name, id.key_algorithm, id.sha256_fingerprint
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.cert_summary.set(text);
                    state.set_ok(format!("Found {} saved local Digital ID(s).", ids.len()));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let inspect_p12 = move || {
        let passphrase = state.cert_password.get_untracked();
        let pick = pick_paths(
            OpenDialog::files()
                .title("Select PKCS#12 (.p12/.pfx) or Certificate File")
                .filter(FileFilter::new(
                    "Certificates & Digital IDs",
                    ["p12", "pfx", "cer", "crt", "pem", "json"],
                )),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(p12_path) = paths.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || {
                inspect_pkcs12_summary(
                    &p12_path,
                    (!passphrase.is_empty()).then_some(passphrase.as_str()),
                )
                .map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(summary)) => {
                    let msg = format!(
                        "Certificate: CN='{}' | Algorithm: {} | Serial: {} | SHA-256: {}",
                        summary.common_name,
                        summary.key_algorithm,
                        summary.serial_hex,
                        summary.sha256_fingerprint
                    );
                    state.cert_summary.set(msg.clone());
                    state.set_ok("Inspected certificate container.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let open_sigs = move || {
        if active_pdf_or_err(state, panes).is_some() {
            state.close();
            run(CommandId::SignaturesPanel);
        }
    };

    let cert_pw_revealed = signal(false);

    section_card(
        "Digital IDs, PKCS#12 & PAdES Digital Signatures",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(view().flex_1().child(labeled_field(
                        move || state.cert_cn.get(),
                        move |v| state.cert_cn.set(v),
                        "Common Name".to_owned(),
                        "Signer Common Name".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.cert_org.get(),
                        move |v| state.cert_org.set(v),
                        "Organization".to_owned(),
                        "Organization".to_owned(),
                    ))),
            )
            .child(masked_password_field(
                move || state.cert_password.get(),
                move |v| state.cert_password.set(v),
                cert_pw_revealed,
                "Passphrase".to_owned(),
                "Key / PKCS#12 Passphrase".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Create Self-Signed Digital ID", true, create_id))
                    .child(pill_button("List Saved IDs", false, list_ids))
                    .child(pill_button("Inspect PKCS#12 / Cert...", false, inspect_p12))
                    .child(pill_button("Open Digital Signatures Workspace", false, open_sigs)),
            )
            .child(report_box(move || {
                let s = state.cert_summary.get();
                if s.is_empty() {
                    "Create a local Ed25519 Digital ID, inspect PKCS#12 containers, or open the PAdES Digital Signatures workspace."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_21_request_esign(state: AllToolsUiState, panes: Panes) -> impl IntoElement {
    let create_pkg = move || {
        let Some(pdf_path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let title = state.esign_title.get_untracked();
        let name = state.esign_recipient_name.get_untracked();
        let email = state.esign_recipient_email.get_untracked();
        let save = SaveDialog::new()
            .title("Save Local E-Sign Package (.exsign)")
            .file_name("request.exsign")
            .filter(FileFilter::new("Ecclesia E-Sign Package", ["exsign"]));
        let answer = pick_save_path(save);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            state.set_working();
            match blocking(move || -> Result<String, String> {
                let recipients = vec![ESignRecipient {
                    id: "r1".to_owned(),
                    name,
                    email,
                    role: "Signer".to_owned(),
                    order: 1,
                    status: ESignRecipientStatus::Pending,
                    signed_at_unix: None,
                    signature_hash: None,
                }];
                let slots = vec![ESignFieldSlot {
                    id: "sig1".to_owned(),
                    recipient_id: "r1".to_owned(),
                    kind: ESignFieldKind::Signature,
                    page: 0,
                    rect: PageRect {
                        x0: 72.0,
                        y0: 660.0,
                        x1: 280.0,
                        y1: 710.0,
                    },
                    required: true,
                    filled_value: None,
                }];
                let env = create_esign_envelope(
                    &pdf_path,
                    title,
                    "Please review and sign locally in EcclesiaPDF.",
                    recipients,
                    slots,
                )
                .map_err(|e| e.to_string())?;
                env.save_to_file(&dest).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Saved offline .exsign package '{}' (ID: {}, SHA-256: {}...).",
                    dest.display(),
                    env.envelope_id,
                    &env.document_sha256[..16.min(env.document_sha256.len())]
                ))
            })
            .await
            {
                Ok(Ok(summary)) => {
                    state.esign_summary.set(summary.clone());
                    state.set_ok("Saved tamper-evident .exsign envelope.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let verify_pkg = move || {
        let active_pdf = panes.active().tabs.shown_path();
        let pick = pick_paths(
            OpenDialog::files()
                .title("Open .exsign Package to Verify Audit Trail")
                .filter(FileFilter::new("Ecclesia E-Sign Package", ["exsign"])),
        );
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(pkg_path) = paths.into_iter().next() else {
                return;
            };
            state.set_working();
            match blocking(move || -> Result<String, String> {
                let env = ESignEnvelope::load_from_file(&pkg_path).map_err(|e| e.to_string())?;
                let rep = verify_esign_envelope(&env, active_pdf.as_deref())
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Envelope '{}'\n- Audit chain valid: {}\n- Document hash matches: {}\n- Signed: {}/{}\n- Issues: {}",
                    env.title,
                    rep.audit_chain_valid,
                    rep.document_hash_matches,
                    rep.signed_recipients,
                    rep.total_recipients,
                    if rep.issues.is_empty() {
                        "None".to_owned()
                    } else {
                        rep.issues.join("; ")
                    }
                ))
            })
            .await
            {
                Ok(Ok(summary)) => {
                    state.esign_summary.set(summary);
                    state.set_ok("Verified .exsign package.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    section_card(
        "Zero-Cloud Local E-Sign Request Package (.exsign)",
        view()
            .gap_3()
            .child(labeled_field(
                move || state.esign_title.get(),
                move |v| state.esign_title.set(v),
                "Agreement Title".to_owned(),
                "Envelope Title".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.esign_recipient_name.get(),
                        move |v| state.esign_recipient_name.set(v),
                        "Signer Name".to_owned(),
                        "Recipient Name".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.esign_recipient_email.get(),
                        move |v| state.esign_recipient_email.set(v),
                        "signer@example.org".to_owned(),
                        "Recipient Email".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Create & Save .exsign Package...", true, create_pkg))
                    .child(pill_button("Verify .exsign Package...", false, verify_pkg)),
            )
            .child(report_box(move || {
                let s = state.esign_summary.get();
                if s.is_empty() {
                    "Create a tamper-evident offline .exsign multi-signer package or verify an existing envelope's SHA-256 audit chain."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

// =============================================================================
// Category E: Protect, Redact & Optimize (Tools 22..=25)
// =============================================================================

fn panel_22_protect_pdf(state: AllToolsUiState, panes: Panes) -> impl IntoElement {
    section_card(
        &t!("pro.security.section_title"),
        security_panel_body(state.security, panes),
    )
}

fn panel_23_redact_pdf(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let staged_selected_count = move || {
        let _rev = state.redact_candidates_rev.get();
        let Some(path) = panes.active().tabs.shown_path() else {
            return 0usize;
        };
        state.redact_candidates.with(|by_doc| {
            by_doc
                .get(&path)
                .map_or(0, |items| items.iter().filter(|c| c.selected).count())
        })
    };

    let build_preset = move || match state.redact_preset.get_untracked() {
        RedactPresetChoice::Ssn => RedactPreset::Ssn,
        RedactPresetChoice::Email => RedactPreset::Email,
        RedactPresetChoice::Phone => RedactPreset::Phone,
        RedactPresetChoice::CreditCard => RedactPreset::CreditCard,
        RedactPresetChoice::Date => RedactPreset::Date,
        RedactPresetChoice::IpAddress => RedactPreset::IpAddress,
        RedactPresetChoice::Custom => RedactPreset::CustomWordList(
            state
                .redact_custom
                .get_untracked()
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
        ),
    };

    let scan_candidates = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let preset = build_preset();
        let scan_path = path.clone();
        state.set_working();
        spawn(async move {
            match blocking(move || {
                scan_redaction_candidates(&scan_path, &preset).map_err(|e| e.to_string())
            })
            .await
            {
                Ok(Ok(items)) => {
                    let count = items.len();
                    let text = if items.is_empty() {
                        "No sensitive pattern matches found.".to_owned()
                    } else {
                        items
                            .iter()
                            .take(20)
                            .map(|c| {
                                format!(
                                    "p.{}: [{}] '{}'",
                                    c.page + 1,
                                    c.preset_label,
                                    c.matched_text
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    state.redact_candidates.with(|by_doc| {
                        if items.is_empty() {
                            by_doc.remove(&path);
                        } else {
                            by_doc.insert(path.clone(), items);
                        }
                    });
                    state
                        .redact_candidates_rev
                        .update(|r| *r = r.wrapping_add(1));
                    state.redact_summary.set(text);
                    state.set_ok(format!("Found {count} redaction candidate(s)."));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let clear_staged = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        state.redact_candidates.with(|by_doc| {
            by_doc.remove(&path);
        });
        state
            .redact_candidates_rev
            .update(|r| *r = r.wrapping_add(1));
        state.redact_summary.set(String::new());
        state.set_ok(t!("pro.redact.cleared"));
    };

    let run_redact = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let candidates = state
            .redact_candidates
            .with(|by_doc| by_doc.get(&path).cloned().unwrap_or_default());
        let selected_count = candidates.iter().filter(|c| c.selected).count();
        if selected_count == 0 {
            state.set_err("Scan and stage at least one redaction candidate first.");
            return;
        }
        let overlay = state.redact_overlay.get_untracked();
        let suggested = derived_pdf_filename(&path, "redacted");
        let dialog = SaveDialog::new()
            .title(t!("pro.redact.save"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                state.set_err(t!("pro.redact.same_file_refused"));
                return;
            }
            state.set_working();
            let src_for_worker = path.clone();
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<String, String> {
                let style = RedactionStyle {
                    overlay_text: (!overlay.trim().is_empty()).then_some(overlay),
                    ..RedactionStyle::default()
                };
                let rep = apply_styled_redactions(
                    &src_for_worker,
                    &dest_for_worker,
                    &candidates,
                    &style,
                )
                .map_err(|e| e.to_string())?;
                if !rep.verified_clean {
                    let _ = std::fs::remove_file(&dest_for_worker);
                    return Err(format!(
                        "Redaction verification failed: {} surviving hit(s) remain; output file was not kept.",
                        rep.remaining_hits
                    ));
                }
                Ok(format!(
                    "Permanently redacted {} hit(s) on {} page(s) (verified clean: true).",
                    rep.applied_count, rep.pages_modified
                ))
            })
            .await;
            match res {
                Ok(Ok(summary)) => {
                    state.redact_candidates.with(|by_doc| {
                        by_doc.remove(&path);
                    });
                    state
                        .redact_candidates_rev
                        .update(|r| *r = r.wrapping_add(1));
                    state.redact_summary.set(summary.clone());
                    state.set_ok(summary);
                    workspaces.open_paths(vec![dest]);
                }
                Ok(Err(err)) => {
                    let failure = format!("Redaction failed (source unchanged): {err}");
                    state.redact_summary.set(failure.clone());
                    state.set_err(failure);
                }
                Err(err) => {
                    let failure = format!("Redaction failed (source unchanged): {err}");
                    state.redact_summary.set(failure.clone());
                    state.set_err(failure);
                }
            }
        });
    };

    let inspect_hidden = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            match blocking(move || inspect_hidden_information(&path).map_err(|e| e.to_string()))
                .await
            {
                Ok(Ok(rep)) => {
                    let summary = format!(
                        "Hidden Info Audit ({} total findings):\n- Metadata keys: {} (XMP: {})\n- Annotations: {} | Links: {} | Bookmarks: {}\n- Form fields: {} | Embedded files: {} | OCG layers: {} | JS actions: {}",
                        rep.total_findings(),
                        rep.metadata_keys.len(),
                        rep.has_xmp_metadata,
                        rep.annotation_count,
                        rep.link_count,
                        rep.bookmark_count,
                        rep.form_field_names.len(),
                        rep.embedded_files.len(),
                        rep.hidden_layers.len(),
                        rep.javascript_actions.len()
                    );
                    state.hidden_info_summary.set(summary);
                    state.set_ok(format!(
                        "Hidden info audit found {} item(s).",
                        rep.total_findings()
                    ));
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let run_sanitize = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let suggested = derived_pdf_filename(&path, "sanitized");
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Sanitized PDF",
            suggested,
            move |dest| {
                if paths_refer_to_same_file(&path, &dest) {
                    return Err(
                        "Choose a new file path instead of overwriting the open PDF.".to_owned(),
                    );
                }
                let rep = sanitize_selected(&path, &dest, &SanitizeSelection::default())
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Sanitized PDF (stripped: {}).",
                    if rep.categories_stripped.is_empty() {
                        "none needed".to_owned()
                    } else {
                        rep.categories_stripped.join(", ")
                    }
                ))
            },
        );
    };

    let preset_chips =
        view()
            .flex_row()
            .flex_wrap()
            .gap_1p5()
            .children(RedactPresetChoice::ALL.into_iter().map(|preset| {
                button()
                    .accessibility_label(preset.label())
                    .on_press(move || state.redact_preset.set(preset))
                    .h(px(28.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(move || {
                        if state.redact_preset.get() == preset {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if state.redact_preset.get() == preset {
                            theme().primary
                        } else {
                            theme().secondary
                        }
                    })
                    .child(
                        text(preset.label())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                if state.redact_preset.get() == preset {
                                    theme().primary_foreground
                                } else {
                                    theme().secondary_foreground
                                }
                            }),
                    )
            }));

    let apply_redact_btn = button()
        .accessibility_label("Permanently Redact...")
        .disabled(move || staged_selected_count() == 0)
        .style_when(move || staged_selected_count() == 0, |s| s.opacity(0.45))
        .on_press(run_redact)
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
            text("Permanently Redact...")
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().primary_foreground),
        );

    let clear_staged_btn = button()
        .accessibility_label(t!("pro.redact.clear_marks"))
        .disabled(move || staged_selected_count() == 0)
        .style_when(move || staged_selected_count() == 0, |s| s.opacity(0.45))
        .on_press(clear_staged)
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

    section_card(
        "Pattern Redaction & Hidden Information Inspector",
        view()
            .gap_3()
            .child(preset_chips)
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.redact_custom.get(),
                        move |v| state.redact_custom.set(v),
                        "Comma-separated words or phrases".to_owned(),
                        "Custom Word List".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.redact_overlay.get(),
                        move |v| state.redact_overlay.set(v),
                        "REDACTED".to_owned(),
                        "Overlay Label".to_owned(),
                    ))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Scan Candidates", false, scan_candidates))
                    .child(clear_staged_btn)
                    .child(apply_redact_btn)
                    .child(pill_button("Inspect Hidden Info", false, inspect_hidden))
                    .child(pill_button("Sanitize Hidden Info...", false, run_sanitize)),
            )
            .child(status_caption(move || {
                let count = staged_selected_count();
                t!("pro.redact.marks_count", count = count)
            }))
            .child(when(
                move || !state.redact_summary.get().is_empty(),
                move || report_box(move || state.redact_summary.get()),
            ))
            .child(when(
                move || !state.hidden_info_summary.get().is_empty(),
                move || report_box(move || state.hidden_info_summary.get()),
            )),
    )
}

fn panel_24_optimize_pdf(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let audit_space = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            match blocking(move || audit_space_usage(&path).map_err(|e| e.to_string())).await {
                Ok(Ok(rep)) => {
                    let rows = vec![
                        SpaceAuditRow {
                            label: "Images".to_owned(),
                            bytes: rep.images as u64,
                            pct: rep.percent_of_total(rep.images) as f32,
                            color_hex: "#dc2626",
                        },
                        SpaceAuditRow {
                            label: "Fonts".to_owned(),
                            bytes: rep.fonts as u64,
                            pct: rep.percent_of_total(rep.fonts) as f32,
                            color_hex: "#2563eb",
                        },
                        SpaceAuditRow {
                            label: "Content Streams".to_owned(),
                            bytes: rep.content_streams as u64,
                            pct: rep.percent_of_total(rep.content_streams) as f32,
                            color_hex: "#059669",
                        },
                        SpaceAuditRow {
                            label: "Annotations & Forms".to_owned(),
                            bytes: rep.annotations_forms as u64,
                            pct: rep.percent_of_total(rep.annotations_forms) as f32,
                            color_hex: "#7c3aed",
                        },
                        SpaceAuditRow {
                            label: "Metadata & Structure".to_owned(),
                            bytes: rep.metadata_structure as u64,
                            pct: rep.percent_of_total(rep.metadata_structure) as f32,
                            color_hex: "#d97706",
                        },
                        SpaceAuditRow {
                            label: "Other / XRef".to_owned(),
                            bytes: rep.other as u64,
                            pct: rep.percent_of_total(rep.other) as f32,
                            color_hex: "#475569",
                        },
                    ];
                    let summary = format!(
                        "Total: {} KB across {} pages ({} PDF objects).",
                        rep.total_bytes / 1024,
                        rep.page_count,
                        rep.object_count
                    );
                    state.optimize_audit_summary.set(summary.clone());
                    state.optimize_audit_bars.with(|slot| *slot = rows);
                    state.optimize_audit_rev.update(|r| *r = r.wrapping_add(1));
                    state.set_ok(summary);
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let run_optimize = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let dpi = state
            .optimize_image_dpi
            .get_untracked()
            .trim()
            .parse::<u32>()
            .unwrap_or(150)
            .clamp(72, 600);
        let quality: u8 = match state.optimize_profile.get_untracked() {
            CompressionProfile::Screen => 55,
            CompressionProfile::Ebook => 75,
            CompressionProfile::Print => 90,
            _ => 75,
        };
        let opts = AdvancedOptimizeOptions {
            color_image_dpi: dpi,
            gray_image_dpi: dpi,
            jpeg_quality: quality,
            ..AdvancedOptimizeOptions::default()
        };
        let suggested = derived_pdf_filename(&path, "optimized");
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Optimized PDF",
            suggested,
            move |dest| {
                let stats =
                    optimize_pdf_advanced(&path, &dest, &opts).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Optimized PDF: {} KB -> {} KB.",
                    stats.original_bytes / 1024,
                    stats.compressed_bytes / 1024
                ))
            },
        );
    };

    let prof_seg = segmented()
        .child(segment_owned(
            t!("pro.compress.screen"),
            move || state.optimize_profile.get() == CompressionProfile::Screen,
            move || {
                state.optimize_profile.set(CompressionProfile::Screen);
                state.optimize_image_dpi.set("72".to_owned());
            },
        ))
        .child(segment_owned(
            t!("pro.compress.ebook"),
            move || state.optimize_profile.get() == CompressionProfile::Ebook,
            move || {
                state.optimize_profile.set(CompressionProfile::Ebook);
                state.optimize_image_dpi.set("150".to_owned());
            },
        ))
        .child(segment_owned(
            t!("pro.compress.print"),
            move || state.optimize_profile.get() == CompressionProfile::Print,
            move || {
                state.optimize_profile.set(CompressionProfile::Print);
                state.optimize_image_dpi.set("300".to_owned());
            },
        ));

    section_card(
        "Audit Space Usage & Granular PDF Optimizer",
        view()
            .gap_3()
            .child(prof_seg)
            .child(labeled_field(
                move || state.optimize_image_dpi.get(),
                move |v| state.optimize_image_dpi.set(v),
                "150".to_owned(),
                "Target Image Downsample DPI".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Audit Space Usage", false, audit_space))
                    .child(pill_button("Optimize & Save PDF...", true, run_optimize)),
            )
            .child(dynamic(move || {
                let _rev = state.optimize_audit_rev.get();
                let bars = state.optimize_audit_bars.with(|v| v.clone());
                view()
                    .w_full()
                    .gap_2()
                    .children(bars.into_iter().map(|row| {
                        let fill = Hsla::parse_hex(row.color_hex).unwrap_or_default();
                        let pct = row.pct.clamp(1.5, 100.0);
                        view()
                            .w_full()
                            .gap_1()
                            .child(
                                view()
                                    .flex_row()
                                    .justify_between()
                                    .child(
                                        text(row.label)
                                            .text_size(px(12.0))
                                            .text_color(move || theme().foreground),
                                    )
                                    .child(
                                        text(format!("{} KB ({:.1}%)", row.bytes / 1024, row.pct))
                                            .text_size(px(11.5))
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            )
                            .child(
                                view()
                                    .w_full()
                                    .h(px(8.0))
                                    .rounded(px(999.0))
                                    .bg(move || theme().secondary)
                                    .overflow_hidden()
                                    .child(
                                        view()
                                            .w(relative(pct / 100.0))
                                            .h_full()
                                            .bg(move || AdaptiveColor::from(fill)),
                                    ),
                            )
                    }))
                    .into_element()
            }))
            .child(when(
                move || !state.optimize_audit_summary.get().is_empty(),
                move || report_box(move || state.optimize_audit_summary.get()),
            )),
    )
}

fn panel_25_pdf_standards(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let convert_std = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let std_target = match state.standard_kind.get_untracked() {
            PdfStandardChoice::PdfA2b => PdfStandard::PdfA2b,
            PdfStandardChoice::PdfX4 => PdfStandard::PdfX4,
        };
        let suggested = match std_target {
            PdfStandard::PdfA2b => "document-pdfa2b.pdf",
            PdfStandard::PdfX4 => "document-pdfx4.pdf",
            _ => "document-standard.pdf",
        };
        let dialog = SaveDialog::new()
            .title("Save Standards-Compliant PDF")
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            state.set_working();
            let dest_open = dest.clone();
            match blocking(move || -> Result<String, String> {
                let rep =
                    convert_to_standard(&path, &dest, std_target).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Converted {} pages to {:?}\nActions:\n- {}\nWarnings: {}",
                    rep.pages_processed,
                    rep.standard,
                    rep.actions_taken.join("\n- "),
                    if rep.warnings.is_empty() {
                        "None".to_owned()
                    } else {
                        rep.warnings.join("; ")
                    }
                ))
            })
            .await
            {
                Ok(Ok(details)) => {
                    state.standard_report.set(details);
                    state.set_ok(format!(
                        "Saved {:?} PDF: {}",
                        std_target,
                        dest_open.display()
                    ));
                    workspaces.open_paths(vec![dest_open]);
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let seg = segmented().children(PdfStandardChoice::ALL.into_iter().map(|kind| {
        segment_owned(
            kind.label().to_owned(),
            move || state.standard_kind.get() == kind,
            move || state.standard_kind.set(kind),
        )
    }));

    section_card(
        "Convert & Save as PDF/A-2b (Archival) or PDF/X-4 (Print)",
        view()
            .gap_3()
            .child(seg)
            .child(view().flex_row().gap_2().child(pill_button(
                "Convert & Save Standards PDF...",
                true,
                convert_std,
            )))
            .child(report_box(move || {
                let r = state.standard_report.get();
                if r.is_empty() {
                    "Embeds ICC OutputIntent, XMP pdfaid/pdfxid metadata, strips prohibited JS/actions, and sets TrimBox/BleedBox."
                        .to_owned()
                } else {
                    r
                }
            })),
    )
}

// =============================================================================
// Category F: Review, Compare, Measure, Print Production & Accessibility (26..=30)
// =============================================================================

fn panel_26_comment_markup(
    state: AllToolsUiState,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    section_card(
        "Comment, Highlight & Review Markup",
        view()
            .gap_3()
            .child(status_caption(|| {
                "Switch directly into EcclesiaPDF's Annotate workspace or open the searchable Annotations List."
                    .to_owned()
            }))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Switch to Annotate Mode", true, move || {
                        state.close();
                        run(CommandId::Mode(Mode::Annotate));
                    }))
                    .child(pill_button("Open Annotations List", false, move || {
                        state.close();
                        run(CommandId::AnnotationList);
                    }))
                    .child(pill_button("Export Annotation Report", false, move || {
                        state.close();
                        run(CommandId::AnnotationReport);
                    })),
            ),
    )
}

fn panel_27_compare_files(
    state: AllToolsUiState,
    panes: Panes,
    _workspaces: Workspaces,
) -> impl IntoElement {
    let pick_right = move || {
        let dialog = OpenDialog::files()
            .title("Select Second PDF to Compare")
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            if let Some(p) = paths.into_iter().next() {
                let label = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                state.compare_right_path.with(|slot| *slot = Some(p));
                state.compare_right_label.set(label);
            }
        });
    };

    let run_compare = move || {
        let Some(left_path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let Some(right_path) = state.compare_right_path.with(|v| v.clone()) else {
            state.set_err("Choose a second PDF file to compare against.");
            return;
        };
        let filter = CompareFilter {
            headers_footers: !state.compare_ignore_hf.get_untracked(),
            include_heatmap_rgba: false,
            ..CompareFilter::default()
        };
        state.set_working();
        spawn(async move {
            let res = blocking(move || -> Result<String, String> {
                let report = compare_pdfs_pro(&left_path, &right_path, &filter)
                    .map_err(|e| e.to_string())?;
                let html = report.export_html();
                let html_out = std::env::temp_dir().join("ecclesiapdf-compare-pro.html");
                let _ = write_atomically(&html_out, html.as_bytes());
                let mut lines = vec![format!(
                    "Compared {} vs {} pages | Total differences: {}",
                    report.left_pages, report.right_pages, report.total_changes
                )];
                for item in report.jump_list.iter().take(12) {
                    lines.push(format!(
                        "- p.{}: [{}] {}",
                        item.page + 1,
                        item.category.label(),
                        item.summary
                    ));
                }
                lines.push(format!("HTML diff report: {}", html_out.display()));
                Ok(lines.join("\n"))
            })
            .await;
            match res {
                Ok(Ok(summary)) => {
                    state.compare_summary.set(summary);
                    state.set_ok("Visual & text comparison complete.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    section_card(
        "Side-by-Side Visual & Text Diff Engine",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Choose Comparison PDF...", false, pick_right))
                    .child(toggle_chip("Ignore Headers/Footers", state.compare_ignore_hf))
                    .child(pill_button("Run Pro Compare & Save HTML", true, run_compare)),
            )
            .child(status_caption(move || {
                let lbl = state.compare_right_label.get();
                if lbl.is_empty() {
                    "Right-side file: not chosen yet.".to_owned()
                } else {
                    format!("Right-side file: {lbl}")
                }
            }))
            .child(report_box(move || {
                let s = state.compare_summary.get();
                if s.is_empty() {
                    "Select a second PDF to run word + visual pixel diffing with synchronized jump list and HTML report."
                        .to_owned()
                } else {
                    s
                }
            })),
    )
}

fn panel_28_measure_tool(
    state: AllToolsUiState,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let preview_ortho = move || {
        let constrained = ortho_constrain(
            PagePoint { x: 0.0, y: 0.0 },
            PagePoint { x: 100.0, y: 12.0 },
        );
        state.set_ok(format!(
            "Calibration ready ({} pts/unit, ortho sample -> ({:.1}, {:.1})).",
            state.measure_scale.get_untracked(),
            constrained.x,
            constrained.y
        ));
    };

    let tools_seg = segmented()
        .child(segment_owned(
            "Distance".to_owned(),
            move || state.measure_tool.get() == MeasureTool::Distance,
            move || state.measure_tool.set(MeasureTool::Distance),
        ))
        .child(segment_owned(
            "Perimeter".to_owned(),
            move || state.measure_tool.get() == MeasureTool::Perimeter,
            move || state.measure_tool.set(MeasureTool::Perimeter),
        ))
        .child(segment_owned(
            "Area".to_owned(),
            move || state.measure_tool.get() == MeasureTool::Area,
            move || state.measure_tool.set(MeasureTool::Area),
        ))
        .child(segment_owned(
            "Angle".to_owned(),
            move || state.measure_tool.get() == MeasureTool::Angle,
            move || state.measure_tool.set(MeasureTool::Angle),
        ));

    let units_seg = segmented()
        .child(segment_owned(
            "mm".to_owned(),
            move || state.measure_unit.get() == LengthUnit::Millimeters,
            move || state.measure_unit.set(LengthUnit::Millimeters),
        ))
        .child(segment_owned(
            "cm".to_owned(),
            move || state.measure_unit.get() == LengthUnit::Centimeters,
            move || state.measure_unit.set(LengthUnit::Centimeters),
        ))
        .child(segment_owned(
            "in".to_owned(),
            move || state.measure_unit.get() == LengthUnit::Inches,
            move || state.measure_unit.set(LengthUnit::Inches),
        ))
        .child(segment_owned(
            "pt".to_owned(),
            move || state.measure_unit.get() == LengthUnit::Points,
            move || state.measure_unit.set(LengthUnit::Points),
        ));

    section_card(
        "Calibrated Vector Measurement, Ortho & Snap",
        view()
            .gap_3()
            .child(tools_seg)
            .child(units_seg)
            .child(labeled_field(
                move || state.measure_scale.get(),
                move |v| state.measure_scale.set(v),
                "2.8346".to_owned(),
                "Calibration (PDF points per unit)".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Ortho Lock (45/90 deg)", state.measure_ortho))
                    .child(toggle_chip(
                        "Vector Endpoint/Midpoint Snap",
                        state.measure_snap,
                    ))
                    .child(pill_button("Verify Calibration", false, preview_ortho))
                    .child(pill_button("Start Measuring on Canvas", true, move || {
                        state.close();
                        run(CommandId::MeasureTool);
                    })),
            ),
    )
}

fn panel_29_print_production(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let run_output_preview = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        let tac_limit_pct = state
            .print_tac_limit
            .get_untracked()
            .trim()
            .parse::<f32>()
            .unwrap_or(300.0)
            .clamp(150.0, 400.0);
        let toggle = InkPlateToggle {
            c: state.print_c.get_untracked(),
            m: state.print_m.get_untracked(),
            y: state.print_y.get_untracked(),
            k: state.print_k.get_untracked(),
            show_tac_warning: true,
            tac_limit_pct,
        };
        state.set_working();
        spawn(async move {
            let res = blocking(move || -> Result<String, String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let intents = read_output_intents(&bytes).unwrap_or_default();
                let seps = inspect_separations(&bytes, page).unwrap_or_default();
                let issues = preflight_page(&bytes, page).unwrap_or_default();
                let preview = preview_pdf_page_separations(&path, page, 96.0, toggle)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Page {} Output Preview & Preflight\n- OutputIntents: {} | Spot Separations: {} | Preflight Issues: {}\n- Mean Ink [C, M, Y, K]: [{:.1}%, {:.1}%, {:.1}%, {:.1}%]\n- Peak TAC: {:.1}% | TAC Hotspot Pixels (>{:.0}%): {} / {}",
                    page + 1,
                    intents.len(),
                    seps.len(),
                    issues.len(),
                    preview.mean_ink_pct[0],
                    preview.mean_ink_pct[1],
                    preview.mean_ink_pct[2],
                    preview.mean_ink_pct[3],
                    preview.max_tac_pct,
                    tac_limit_pct,
                    preview.tac_hotspot_pixels,
                    preview.total_pixels
                ))
            })
            .await;
            match res {
                Ok(Ok(rep)) => {
                    state.print_report.set(rep);
                    state.set_ok("Completed CMYK Output Preview & Preflight.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let add_marks = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Printer Marks",
            "printer-marks.pdf",
            move |dest| {
                let pages = add_printer_marks(&path, &dest, &PrinterMarksSpec::default())
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Added crop, bleed, registration marks & color bars to {pages} page(s)."
                ))
            },
        );
    };

    let fix_hairlines_action = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Hairline-Fixed PDF",
            "hairlines-fixed.pdf",
            move |dest| {
                let fixed = fix_hairlines(&path, &dest, 0.25).map_err(|e| e.to_string())?;
                Ok(format!("Widened {fixed} hairline stroke(s) to >= 0.25 pt."))
            },
        );
    };

    section_card(
        "Output Preview (CMYK/TAC), Preflight Fixups, Printer Marks & Hairlines",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip("Cyan (C)", state.print_c))
                    .child(toggle_chip("Magenta (M)", state.print_m))
                    .child(toggle_chip("Yellow (Y)", state.print_y))
                    .child(toggle_chip("Key / Black (K)", state.print_k)),
            )
            .child(labeled_field(
                move || state.print_tac_limit.get(),
                move |v| state.print_tac_limit.set(v),
                "300".to_owned(),
                "TAC Warning Limit (% ink)".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        "Run CMYK/TAC Output Preview",
                        true,
                        run_output_preview,
                    ))
                    .child(pill_button("Add Printer Marks...", false, add_marks))
                    .child(pill_button("Fix Hairlines (>=0.25pt)...", false, fix_hairlines_action)),
            )
            .child(report_box(move || {
                let r = state.print_report.get();
                if r.is_empty() {
                    "Run CMYK/TAC Output Preview, add prepress crop/registration marks, or thicken thin hairline strokes."
                        .to_owned()
                } else {
                    r
                }
            })),
    )
}

fn panel_30_accessibility(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let run_audit = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let page = panes.active().pages.current();
        state.set_working();
        spawn(async move {
            let res = blocking(move || -> Result<String, String> {
                let report = run_accessibility_check(&path).map_err(|e| e.to_string())?;
                let html = export_accessibility_report_html(&report);
                let html_out = std::env::temp_dir().join("ecclesiapdf-a11y-report.html");
                let _ = write_atomically(&html_out, html.as_bytes());
                let figs = list_figure_alt_texts(&path).unwrap_or_default();
                let order = extract_reading_order(&path, page).unwrap_or_default();
                let mut lines = vec![format!(
                    "WCAG / PDF-UA Audit: {} passed, {} failed, {} manual check",
                    report.passed_count(),
                    report.failed_count(),
                    report.manual_count()
                )];
                for issue in &report.issues {
                    lines.push(format!(
                        "- [{:?}] {}: {}",
                        issue.status, issue.title, issue.details
                    ));
                }
                lines.push(format!(
                    "Figures detected: {} | Reading-order blocks on p.{}: {}",
                    figs.len(),
                    page + 1,
                    order.len()
                ));
                lines.push(format!("HTML report saved: {}", html_out.display()));
                Ok(lines.join("\n"))
            })
            .await;
            match res {
                Ok(Ok(rep)) => {
                    state.a11y_report.set(rep);
                    state.set_ok("Completed PDF/UA & WCAG accessibility audit.");
                }
                Ok(Err(err)) => state.set_err(err),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let apply_fixes = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let title_raw = state.a11y_title.get_untracked();
        let lang_raw = state.a11y_lang.get_untracked();
        let alt_default = state.a11y_alt_text.get_untracked();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save Remediated Accessible PDF",
            "accessible-pdfua.pdf",
            move |dest| {
                let figs = list_figure_alt_texts(&path).unwrap_or_default();
                let mut alt_texts = BTreeMap::new();
                if !alt_default.trim().is_empty() {
                    for fig in &figs {
                        if fig.alt_text.is_none() {
                            alt_texts.insert((fig.page, fig.index), alt_default.clone());
                        }
                    }
                }
                let spec = AccessibilityFixSpec {
                    title: (!title_raw.trim().is_empty()).then_some(title_raw),
                    language: (!lang_raw.trim().is_empty()).then_some(lang_raw),
                    autotag_pages: true,
                    set_tab_order_structure: true,
                    alt_texts,
                    reading_order_overrides: BTreeMap::new(),
                };
                let rep =
                    apply_accessibility_fixes(&path, &dest, &spec).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Applied PDF/UA fixes: tagged={}, {} pages, {} struct elements, {} alt texts.",
                    rep.marked_tagged,
                    rep.pages_tagged,
                    rep.struct_elements_written,
                    rep.alt_texts_written
                ))
            },
        );
    };

    section_card(
        "Accessibility (WCAG / PDF-UA) Audit, Autotag, Alt-Text & Reading Order",
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_3()
                    .child(view().flex_1().child(labeled_field(
                        move || state.a11y_title.get(),
                        move |v| state.a11y_title.set(v),
                        "Accessible Document Title".to_owned(),
                        "Document Title".to_owned(),
                    )))
                    .child(view().flex_1().child(labeled_field(
                        move || state.a11y_lang.get(),
                        move |v| state.a11y_lang.set(v),
                        "en-US".to_owned(),
                        "Document Language (/Lang)".to_owned(),
                    ))),
            )
            .child(labeled_field(
                move || state.a11y_alt_text.get(),
                move |v| state.a11y_alt_text.set(v),
                "Descriptive figure alternative text".to_owned(),
                "Default Alt-Text for Untagged Figures".to_owned(),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button("Run Full WCAG / PDF-UA Audit", false, run_audit))
                    .child(pill_button(
                        "Autotag & Apply Accessibility Fixes...",
                        true,
                        apply_fixes,
                    )),
            )
            .child(report_box(move || {
                let r = state.a11y_report.get();
                if r.is_empty() {
                    "Run a full PDF/UA & WCAG audit or autotag the PDF with Title, /Lang, /StructTreeRoot, /Tabs /S, and Figure /Alt descriptions."
                        .to_owned()
                } else {
                    r
                }
            })),
    )
}

// ===========================================================================
// Tool 31: Create Custom Tool (Named Custom Tool Sets)
// ===========================================================================

fn custom_tools_store_path() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf"))
        .join("custom_tools.json")
}

fn parse_tool_number_list(raw: &str) -> Result<Vec<u8>, String> {
    let mut ids = Vec::new();
    for tok in raw.split([',', ';', ' ']) {
        let trimmed = tok.trim().trim_start_matches('#');
        if trimmed.is_empty() {
            continue;
        }
        let num = trimmed
            .parse::<u8>()
            .map_err(|_| format!("Invalid tool number '{trimmed}'. Use numbers 1..=34."))?;
        if ProToolId::from_number(num).is_none() {
            return Err(format!("Tool #{num} is out of range (1..=34)."));
        }
        ids.push(num);
    }
    if ids.is_empty() {
        return Err("Enter at least one tool number (1..=34), e.g. 5,14,23,32.".to_owned());
    }
    Ok(ids)
}

fn panel_31_custom_tool(state: AllToolsUiState, live: Live) -> impl IntoElement {
    let save_set = move || {
        let name = state.custom_set_name.get_untracked();
        let desc = state.custom_set_desc.get_untracked();
        let raw_ids = state.custom_set_tools.get_untracked();
        let ids = match parse_tool_number_list(&raw_ids) {
            Ok(v) => v,
            Err(err) => {
                state.set_err(err);
                return;
            }
        };
        let path = custom_tools_store_path();
        let mut store = CustomToolStore::load(&path).unwrap_or_default();
        match CustomToolSet::new(name, desc, ids).and_then(|set| {
            let set_name = set.name.clone();
            store.upsert(set)?;
            store.save(&path)?;
            Ok(set_name)
        }) {
            Ok(set_name) => {
                state.custom_sets_rev.update(|r| *r = r.wrapping_add(1));
                state.set_ok(format!("Saved custom tool set '{set_name}'."));
            }
            Err(err) => state.set_err(err.to_string()),
        }
    };

    let load_starters = move || {
        let path = custom_tools_store_path();
        let mut store = CustomToolStore::load(&path).unwrap_or_default();
        let starters = CustomToolStore::builtin_starter_sets();
        let count = starters.len();
        for set in starters {
            let _ = store.upsert(set);
        }
        match store.save(&path) {
            Ok(()) => {
                state.custom_sets_rev.update(|r| *r = r.wrapping_add(1));
                state.set_ok(format!("Loaded {count} starter custom tool sets."));
            }
            Err(err) => state.set_err(err.to_string()),
        }
    };

    let export_sets = move || {
        let dialog = SaveDialog::new()
            .title("Export Custom Tool Sets (JSON)")
            .file_name("ecclesia-custom-tools.json")
            .filter(FileFilter::new("JSON", ["json"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let path = custom_tools_store_path();
            let store = CustomToolStore::load(&path).unwrap_or_default();
            match store.save(&dest) {
                Ok(()) => state.set_ok(format!(
                    "Exported {} custom tool sets to {}.",
                    store.sets.len(),
                    dest.display()
                )),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let import_sets = move || {
        let dialog = OpenDialog::files()
            .title("Import Custom Tool Sets (JSON)")
            .filter(FileFilter::new("JSON", ["json"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(src) = paths.into_iter().next() else {
                return;
            };
            let raw = match std::fs::read_to_string(&src) {
                Ok(s) => s,
                Err(err) => {
                    state.set_err(err.to_string());
                    return;
                }
            };
            let path = custom_tools_store_path();
            let mut store = CustomToolStore::load(&path).unwrap_or_default();
            match store.import_json(&raw).and_then(|n| {
                store.save(&path)?;
                Ok(n)
            }) {
                Ok(n) => {
                    state.custom_sets_rev.update(|r| *r = r.wrapping_add(1));
                    state.set_ok(format!("Imported {n} custom tool sets."));
                }
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    view()
        .w_full()
        .gap_4()
        .child(section_card(
            "Create or Update Custom Tool Set",
            view()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .gap_3()
                        .child(view().flex_1().child(labeled_field(
                            move || state.custom_set_name.get(),
                            move |v| state.custom_set_name.set(v),
                            "My Legal Workflow".to_owned(),
                            "Custom Tool Set Name".to_owned(),
                        )))
                        .child(view().flex_1().child(labeled_field(
                            move || state.custom_set_tools.get(),
                            move |v| state.custom_set_tools.set(v),
                            "5,14,23,24,32".to_owned(),
                            "Tool Numbers (1..=34, comma-separated)".to_owned(),
                        ))),
                )
                .child(labeled_field(
                    move || state.custom_set_desc.get(),
                    move |v| state.custom_set_desc.set(v),
                    "Short description of this tool bundle".to_owned(),
                    "Description".to_owned(),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(pill_button("Save Custom Tool Set", true, save_set))
                        .child(pill_button("Load Starter Bundles", false, load_starters))
                        .child(pill_button("Export JSON...", false, export_sets))
                        .child(pill_button("Import JSON...", false, import_sets)),
                ),
        ))
        .child(section_card(
            "Saved Custom Tool Sets",
            dynamic(move || {
                let _rev = state.custom_sets_rev.get();
                let icon_pack = ProToolIconPack::from_live(live);
                let store = CustomToolStore::load(&custom_tools_store_path()).unwrap_or_default();
                if store.sets.is_empty() {
                    return text(
                        "No custom tool sets saved yet. Save one above or click 'Load Starter Bundles'."
                            .to_owned(),
                    )
                    .text_size(px(12.5))
                    .text_color(move || theme().muted_foreground)
                    .into_element();
                }

                let mut list = view().w_full().gap_3();
                for set in store.sets {
                    let set_id_del = set.id.clone();
                    let set_name_pin = set.name.clone();
                    let set_tools_pin = set.tool_ids.clone();
                    let tools: Vec<ProToolId> = set
                        .tool_ids
                        .iter()
                        .filter_map(|&n| ProToolId::from_number(n))
                        .collect();

                    let chip_row = view().w_full().flex_row().flex_wrap().gap_2().children(
                        tools.into_iter().map(move |tool| {
                            let title = t!(tool.title_key());
                            button()
                                .accessibility_label(title.clone())
                                .on_press(move || state.open_tool(tool))
                                .h(px(30.0))
                                .px_2p5()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background)
                                .hover(|s| s.bg(move || theme().accent))
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(tool.icon_element_for(icon_pack, 16.0))
                                .child(
                                    text(format!("#{:02} {title}", tool.number()))
                                        .text_size(px(11.5))
                                        .text_color(move || theme().foreground),
                                )
                        }),
                    );

                    list = list.child(
                        view()
                            .w_full()
                            .p_3()
                            .gap_2()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().secondary)
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(
                                                text(set.name)
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(move || theme().foreground),
                                            )
                                            .child(
                                                text(set.description)
                                                    .text_size(px(11.5))
                                                    .text_color(move || theme().muted_foreground),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(pill_button("Pin All", false, move || {
                                                let mut pinned = pinned_tools(live);
                                                for &n in &set_tools_pin {
                                                    if let Some(t) = ProToolId::from_number(n)
                                                        && !pinned.contains(&t)
                                                    {
                                                        pinned.push(t);
                                                    }
                                                }
                                                let encoded = serialize_pinned_slugs(&pinned);
                                                live.change(|s| {
                                                    s.set_text(PRO_TOOLS_PINNED_KEY, Some(&encoded));
                                                });
                                                state.pinned_rev.update(|r| *r = r.wrapping_add(1));
                                                state.set_ok(format!(
                                                    "Pinned all tools from '{set_name_pin}' to Quick Rail."
                                                ));
                                            }))
                                            .child(pill_button("Delete", false, move || {
                                                let path = custom_tools_store_path();
                                                let mut st = CustomToolStore::load(&path)
                                                    .unwrap_or_default();
                                                if st.remove(&set_id_del) && st.save(&path).is_ok() {
                                                    state
                                                        .custom_sets_rev
                                                        .update(|r| *r = r.wrapping_add(1));
                                                    state.set_ok("Deleted custom tool set.");
                                                }
                                            })),
                                    ),
                            )
                            .child(chip_row),
                    );
                }
                list.into_element()
            }),
        ))
}

// ===========================================================================
// Tool 32: Action Wizard (Multi-Step Batch PDF Pipeline)
// ===========================================================================

fn panel_32_action_wizard(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let presets = ActionPipeline::builtin_presets();
    let preset_names: Vec<String> = presets.iter().map(|p| p.name.clone()).collect();

    let preset_bar = preset_names
        .into_iter()
        .enumerate()
        .fold(segmented(), |bar, (idx, name)| {
            bar.child(segment_owned(
                name,
                move || state.action_preset_idx.get() == idx,
                move || state.action_preset_idx.set(idx),
            ))
        });

    let add_active = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.action_files.with(|files| {
            if !files.contains(&path) {
                files.push(path);
            }
        });
        state.action_files_rev.update(|r| *r = r.wrapping_add(1));
        state.set_ok("Added active PDF to Action Wizard queue.");
    };

    let add_files = move || {
        let dialog = OpenDialog::files()
            .multiple(true)
            .title("Select PDFs for Action Wizard Batch")
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let added = paths.len();
            state.action_files.with(|files| {
                for p in paths {
                    if !files.contains(&p) {
                        files.push(p);
                    }
                }
            });
            state.action_files_rev.update(|r| *r = r.wrapping_add(1));
            state.set_ok(format!("Added {added} PDF(s) to Action Wizard queue."));
        });
    };

    let clear_queue = move || {
        state.action_files.with(Vec::clear);
        state.action_files_rev.update(|r| *r = r.wrapping_add(1));
        state.set_ok("Cleared Action Wizard queue.");
    };

    let run_pipeline = move || {
        let mut files = state.action_files.get();
        if files.is_empty() {
            if let Some(active) = panes.active().tabs.shown_path() {
                files.push(active);
            } else {
                state.set_err("Add at least one PDF (or open a PDF) before running Action Wizard.");
                return;
            }
        }
        let all_presets = ActionPipeline::builtin_presets();
        let idx = state
            .action_preset_idx
            .get_untracked()
            .min(all_presets.len().saturating_sub(1));
        let pipeline = all_presets[idx].clone();

        let pick =
            pick_paths(OpenDialog::folders().title("Select Output Folder for Action Wizard"));
        spawn(async move {
            let Ok(Some(folders)) = pick.await else {
                return;
            };
            let Some(out_dir) = folders.into_iter().next() else {
                return;
            };
            state.set_working();
            let res = blocking(move || run_action_pipeline(&files, &out_dir, &pipeline)).await;
            match res {
                Ok(Ok(report)) => {
                    let mut lines = vec![format!(
                        "Action '{}' complete: {} succeeded, {} failed",
                        report.pipeline_name,
                        report.succeeded_count(),
                        report.failed_count()
                    )];
                    let mut first_pdf = None;
                    for outcome in &report.outcomes {
                        if let Some(ref out_pdf) = outcome.output_pdf {
                            if first_pdf.is_none() {
                                first_pdf = Some(out_pdf.clone());
                            }
                            lines.push(format!(
                                "- OK ({} steps): {} (+{} companion files)",
                                outcome.steps_completed,
                                out_pdf.display(),
                                outcome.companion_outputs.len()
                            ));
                        } else if let Some(ref err) = outcome.error {
                            lines.push(format!(
                                "- FAILED ({}): {err}",
                                outcome.input_path.display()
                            ));
                        }
                    }
                    state.action_report.set(lines.join("\n"));
                    state.set_ok(format!(
                        "Action Wizard finished: {} succeeded, {} failed.",
                        report.succeeded_count(),
                        report.failed_count()
                    ));
                    if let Some(pdf) = first_pdf {
                        workspaces.open_paths(vec![pdf]);
                    }
                }
                Ok(Err(err)) => state.set_err(err.to_string()),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let export_pipeline_json = move || {
        let all_presets = ActionPipeline::builtin_presets();
        let idx = state
            .action_preset_idx
            .get_untracked()
            .min(all_presets.len().saturating_sub(1));
        let pipeline = all_presets[idx].clone();
        let suggested = format!("{}.action.json", pipeline.id);
        let dialog = SaveDialog::new()
            .title("Export Action Pipeline Definition (JSON)")
            .file_name(suggested)
            .filter(FileFilter::new("JSON", ["json"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            match pipeline.save_json(&dest) {
                Ok(()) => state.set_ok(format!("Saved pipeline JSON to {}.", dest.display())),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    view()
        .w_full()
        .gap_4()
        .child(section_card(
            "Select Action Wizard Pipeline Preset",
            view()
                .gap_3()
                .child(preset_bar)
                .child(report_box(move || {
                    let all_presets = ActionPipeline::builtin_presets();
                    let idx = state
                        .action_preset_idx
                        .get()
                        .min(all_presets.len().saturating_sub(1));
                    let p = &all_presets[idx];
                    let mut lines = vec![format!("{} - {}", p.name, p.description)];
                    for (i, step) in p.steps.iter().enumerate() {
                        lines.push(format!("  {}. {}", i + 1, step.label()));
                    }
                    lines.join("\n")
                })),
        ))
        .child(section_card(
            "Batch Input Queue & Execution",
            view()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(pill_button("Add Active PDF", false, add_active))
                        .child(pill_button("Add PDFs...", false, add_files))
                        .child(pill_button("Clear Queue", false, clear_queue))
                        .child(pill_button(
                            "Export Pipeline JSON...",
                            false,
                            export_pipeline_json,
                        ))
                        .child(pill_button("Run Action Pipeline...", true, run_pipeline)),
                )
                .child(report_box(move || {
                    let _rev = state.action_files_rev.get();
                    let files = state.action_files.get();
                    let rep = state.action_report.get();
                    let mut lines = Vec::new();
                    if files.is_empty() {
                        lines.push(
                            "Queue is empty (running will automatically process the active open PDF)."
                                .to_owned(),
                        );
                    } else {
                        lines.push(format!("Queued PDFs ({}):", files.len()));
                        for (i, f) in files.iter().enumerate() {
                            lines.push(format!("  {}. {}", i + 1, f.display()));
                        }
                    }
                    if !rep.is_empty() {
                        lines.push(String::new());
                        lines.push(rep);
                    }
                    lines.join("\n")
                })),
        ))
}

// ===========================================================================
// Tool 33: Index (Portable Multi-PDF Full-Text Catalog Indexer & Search)
// ===========================================================================

fn panel_33_index(
    state: AllToolsUiState,
    _panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let pick_folder = move || {
        let pick = pick_paths(OpenDialog::folders().title("Select Folder of PDFs to Index"));
        spawn(async move {
            let Ok(Some(folders)) = pick.await else {
                return;
            };
            if let Some(dir) = folders.into_iter().next() {
                state.index_folder.set(dir.to_string_lossy().into_owned());
            }
        });
    };

    let build_index = move || {
        let folder_str = state.index_folder.get_untracked();
        if folder_str.trim().is_empty() {
            state.set_err("Choose a folder containing PDF files to index first.");
            return;
        }
        let folder = PathBuf::from(folder_str.trim());
        let recursive = state.index_recursive.get_untracked();
        let dialog = SaveDialog::new()
            .title("Save Portable PDF Catalog Index")
            .file_name("catalog.ecclesia-index.json")
            .filter(FileFilter::new("Ecclesia Index JSON", ["json"]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            let Ok(Some(out_path)) = answer.await else {
                return;
            };
            state.set_working();
            let out_clone = out_path.clone();
            let res =
                blocking(move || build_pdf_catalog_index(&folder, recursive, &out_clone)).await;
            match res {
                Ok(Ok(summary)) => {
                    state
                        .index_file
                        .set(summary.index_path.to_string_lossy().into_owned());
                    let msg = format!(
                        "Indexed {} PDFs ({} pages, {} unique terms) -> {}",
                        summary.document_count,
                        summary.total_pages,
                        summary.unique_terms,
                        summary.index_path.display()
                    );
                    state.index_summary.set(msg.clone());
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(err.to_string()),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let open_existing_index = move || {
        let dialog = OpenDialog::files()
            .title("Open Existing Catalog Index (.ecclesia-index.json)")
            .filter(FileFilter::new("Ecclesia Index JSON", ["json"]));
        let pick = pick_paths(dialog);
        spawn(async move {
            let Ok(Some(paths)) = pick.await else {
                return;
            };
            let Some(index_path) = paths.into_iter().next() else {
                return;
            };
            state.set_working();
            let res = blocking(move || inspect_pdf_catalog_index(&index_path)).await;
            match res {
                Ok(Ok(summary)) => {
                    state
                        .index_file
                        .set(summary.index_path.to_string_lossy().into_owned());
                    let msg = format!(
                        "Loaded catalog: {} PDFs, {} pages, {} unique terms (root: {})",
                        summary.document_count,
                        summary.total_pages,
                        summary.unique_terms,
                        summary.root_folder.display()
                    );
                    state.index_summary.set(msg.clone());
                    state.set_ok(msg);
                }
                Ok(Err(err)) => state.set_err(err.to_string()),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let run_search = move || {
        let idx_str = state.index_file.get_untracked();
        if idx_str.trim().is_empty() {
            state.set_err("Build or open a catalog index file first.");
            return;
        }
        let query = state.index_query.get_untracked();
        if query.trim().is_empty() {
            state.set_err("Enter a search query.");
            return;
        }
        let idx_path = PathBuf::from(idx_str.trim());
        let case_sensitive = state.index_case_sensitive.get_untracked();
        let whole_word = state.index_whole_word.get_untracked();
        state.set_working();
        spawn(async move {
            let res = blocking(move || {
                search_pdf_catalog_index(&idx_path, &query, case_sensitive, whole_word)
            })
            .await;
            match res {
                Ok(Ok(hits)) => {
                    let count = hits.len();
                    state.index_hits.with(|slot| *slot = hits);
                    state.index_hits_rev.update(|r| *r = r.wrapping_add(1));
                    state.set_ok(format!("Found {count} matching page(s) in catalog index."));
                }
                Ok(Err(err)) => state.set_err(err.to_string()),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    view()
        .w_full()
        .gap_4()
        .child(section_card(
            "Build or Load Multi-PDF Full-Text Catalog Index",
            view()
                .gap_3()
                .child(labeled_field(
                    move || state.index_folder.get(),
                    move |v| state.index_folder.set(v),
                    "C:\\Documents\\ResearchPDFs".to_owned(),
                    "Folder of PDFs to Index".to_owned(),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(toggle_chip("Recursive Subfolders", state.index_recursive))
                        .child(pill_button("Choose Folder...", false, pick_folder))
                        .child(pill_button("Open Existing Index...", false, open_existing_index))
                        .child(pill_button("Build Catalog Index...", true, build_index)),
                )
                .child(report_box(move || {
                    let s = state.index_summary.get();
                    if s.is_empty() {
                        "Choose a folder of PDFs and click 'Build Catalog Index...' to generate a portable inverted full-text index (.ecclesia-index.json)."
                            .to_owned()
                    } else {
                        s
                    }
                })),
        ))
        .child(section_card(
            "Instant Multi-PDF Catalog Search",
            view()
                .gap_3()
                .child(labeled_field(
                    move || state.index_query.get(),
                    move |v| state.index_query.set(v),
                    "Enter search phrase or keywords".to_owned(),
                    "Search Catalog".to_owned(),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(toggle_chip("Case Sensitive", state.index_case_sensitive))
                        .child(toggle_chip("Whole Word", state.index_whole_word))
                        .child(pill_button("Search Index", true, run_search)),
                )
                .child(dynamic(move || {
                    let _rev = state.index_hits_rev.get();
                    let hits = state.index_hits.get();
                    if hits.is_empty() {
                        return text("No search results yet.".to_owned())
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground)
                            .into_element();
                    }
                    let mut list = view().w_full().gap_2();
                    for hit in hits.into_iter().take(40) {
                        let open_path = hit.file_path.clone();
                        let fname = hit
                            .file_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Document.pdf")
                            .to_owned();
                        list = list.child(
                            view()
                                .w_full()
                                .p_2p5()
                                .gap_1()
                                .rounded(px(7.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background)
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            text(format!(
                                                "{fname} - Page {} ({} match(es))",
                                                hit.page + 1,
                                                hit.match_count
                                            ))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || theme().foreground),
                                        )
                                        .child(pill_button("Open PDF", false, move || {
                                            workspaces.open_paths(vec![open_path.clone()]);
                                            state.close();
                                        })),
                                )
                                .child(
                                    text(hit.snippet)
                                        .text_size(px(11.5))
                                        .text_color(move || theme().muted_foreground),
                                ),
                        );
                    }
                    list.into_element()
                })),
        ))
}

// ===========================================================================
// Tool 34: JavaScript (Document Scripts, Lifecycle Triggers & Validator)
// ===========================================================================

fn panel_34_javascript(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let trigger_bar =
        DocumentJsTrigger::ALL
            .into_iter()
            .enumerate()
            .fold(segmented(), |bar, (idx, trig)| {
                let short = match trig {
                    DocumentJsTrigger::Open => "Open",
                    DocumentJsTrigger::WillClose => "Will Close",
                    DocumentJsTrigger::WillSave => "Will Save",
                    DocumentJsTrigger::DidSave => "Did Save",
                    DocumentJsTrigger::WillPrint => "Will Print",
                    DocumentJsTrigger::DidPrint => "Did Print",
                    _ => "Trigger",
                };
                bar.child(segment_owned(
                    short.to_owned(),
                    move || state.js_trigger_idx.get() == idx,
                    move || state.js_trigger_idx.set(idx),
                ))
            });

    let inspect_scripts = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        state.set_working();
        spawn(async move {
            let res = blocking(move || list_document_scripts(&path)).await;
            match res {
                Ok(Ok(entries)) => {
                    if entries.is_empty() {
                        state.js_summary.set(
                            "No document-level JavaScript or trigger actions found in this PDF."
                                .to_owned(),
                        );
                        state.set_ok("Inspected PDF: 0 document JavaScript entries.");
                    } else {
                        let mut lines =
                            vec![format!("Found {} JavaScript entry(s):", entries.len())];
                        for entry in &entries {
                            let kind = if entry.trigger.is_some() {
                                "Trigger"
                            } else {
                                "Named (/Names /JavaScript)"
                            };
                            let preview: String =
                                entry.script.lines().take(2).collect::<Vec<_>>().join(" ");
                            lines.push(format!(
                                "- [{kind}] {} ({} bytes): {preview}",
                                entry.name, entry.byte_len
                            ));
                        }
                        state.js_summary.set(lines.join("\n"));
                        state.set_ok(format!(
                            "Inspected PDF: {} document JavaScript entry(s).",
                            entries.len()
                        ));
                    }
                }
                Ok(Err(err)) => state.set_err(err.to_string()),
                Err(err) => state.set_err(err.to_string()),
            }
        });
    };

    let validate_js = move || {
        let code = state.js_script_body.get_untracked();
        let report = validate_pdf_js_snippet(&code);
        let mut lines = vec![format!(
            "Validation: {} ({} line(s), {} issue(s))",
            if report.syntax_ok {
                "SYNTAX OK"
            } else {
                "SYNTAX ERRORS"
            },
            report.line_count,
            report.issues.len()
        )];
        for issue in &report.issues {
            let tag = match issue.severity {
                JsIssueSeverity::Error => "ERROR",
                JsIssueSeverity::Warning => "WARN",
                _ => "INFO",
            };
            lines.push(format!("- [{tag}] line {}: {}", issue.line, issue.message));
        }
        state.js_summary.set(lines.join("\n"));
        if report.syntax_ok {
            state.set_ok("JavaScript lexical & security validation passed.");
        } else {
            state.set_err("JavaScript validation found syntax errors (see report below).");
        }
    };

    let save_named_script = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let name = state.js_script_name.get_untracked();
        let body = state.js_script_body.get_untracked();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Document JavaScript",
            "with-document-js.pdf",
            move |dest| {
                let total = upsert_document_script(&path, &dest, &name, &body)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Saved named script '{}' ({total} named script(s) total) to {}.",
                    name.trim(),
                    dest.display()
                ))
            },
        );
    };

    let delete_named_script = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let name = state.js_script_name.get_untracked();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF After Deleting Named JavaScript",
            "script-removed.pdf",
            move |dest| {
                let removed =
                    delete_document_script(&path, &dest, &name).map_err(|e| e.to_string())?;
                Ok(if removed {
                    format!(
                        "Deleted named script '{}' -> {}",
                        name.trim(),
                        dest.display()
                    )
                } else {
                    format!(
                        "No named script '{}' found; wrote clean copy to {}.",
                        name.trim(),
                        dest.display()
                    )
                })
            },
        );
    };

    let attach_trigger = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let idx = state
            .js_trigger_idx
            .get_untracked()
            .min(DocumentJsTrigger::ALL.len() - 1);
        let trigger = DocumentJsTrigger::ALL[idx];
        let body = state.js_script_body.get_untracked();
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Document Action Trigger",
            "with-trigger-js.pdf",
            move |dest| {
                set_document_trigger_action(&path, &dest, trigger, Some(&body))
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Attached JavaScript to {} -> {}",
                    trigger.label(),
                    dest.display()
                ))
            },
        );
    };

    let clear_trigger = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        let idx = state
            .js_trigger_idx
            .get_untracked()
            .min(DocumentJsTrigger::ALL.len() - 1);
        let trigger = DocumentJsTrigger::ALL[idx];
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with Trigger Cleared",
            "trigger-cleared.pdf",
            move |dest| {
                set_document_trigger_action(&path, &dest, trigger, None)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Cleared {} -> {}", trigger.label(), dest.display()))
            },
        );
    };

    let strip_all_js = move || {
        let Some(path) = active_pdf_or_err(state, panes) else {
            return;
        };
        save_pdf_via_writer(
            state,
            workspaces,
            "Save PDF with All JavaScript Stripped",
            "no-javascript.pdf",
            move |dest| {
                let count = strip_all_document_scripts(&path, &dest).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Stripped {count} JavaScript action(s) -> {}",
                    dest.display()
                ))
            },
        );
    };

    view()
        .w_full()
        .gap_4()
        .child(section_card(
            "Document JavaScript Editor & Lifecycle Triggers",
            view()
                .gap_3()
                .child(labeled_field(
                    move || state.js_script_name.get(),
                    move |v| state.js_script_name.set(v),
                    "init_script".to_owned(),
                    "Named Script ID (/Names /JavaScript)".to_owned(),
                ))
                .child(labeled_field(
                    move || state.js_script_body.get(),
                    move |v| state.js_script_body.set(v),
                    "console.println('Ready');".to_owned(),
                    "JavaScript Source".to_owned(),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(pill_button("Inspect Document Scripts", false, inspect_scripts))
                        .child(pill_button("Validate Syntax & Security", false, validate_js))
                        .child(pill_button("Save Named Script...", true, save_named_script))
                        .child(pill_button(
                            "Delete Named Script...",
                            false,
                            delete_named_script,
                        )),
                )
                .child(trigger_bar)
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(pill_button("Attach to Selected Trigger...", true, attach_trigger))
                        .child(pill_button("Clear Selected Trigger...", false, clear_trigger))
                        .child(pill_button("Strip All JavaScript...", false, strip_all_js)),
                )
                .child(report_box(move || {
                    let s = state.js_summary.get();
                    if s.is_empty() {
                        "Inspect embedded /Names /JavaScript entries and Catalog /OpenAction or /AA hooks, validate script syntax/security, attach scripts, or strip all JavaScript."
                            .to_owned()
                    } else {
                        s
                    }
                })),
        ))
}

/// Parses `#RRGGBB` into normalized `[r, g, b]` (`0.0..=1.0`).
#[must_use]
fn parse_hex_rgb(raw: &str) -> Option<[f32; 3]> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    ])
}

/// Parses `"x0,y0,x1,y1"` into `[f32; 4]`.
#[must_use]
fn parse_rect_csv(raw: &str) -> Option<[f32; 4]> {
    let parts: Vec<f32> = raw
        .split(',')
        .map(|p| p.trim().parse::<f32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.len() != 4 {
        return None;
    }
    Some([parts[0], parts[1], parts[2], parts[3]])
}

/// Parses `"x,y"` into `(f32, f32)`.
#[must_use]
fn parse_xy_csv(raw: &str) -> Option<(f32, f32)> {
    let (a, b) = raw.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}
