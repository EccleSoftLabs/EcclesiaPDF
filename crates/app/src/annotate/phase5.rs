//! Phase 5 Annotation, Handwriting & OCR UI actions and dialogs:
//! - A.26 Annotation Report Export (Markdown, HTML, CSV, PDF summary + page crops)
//! - A.27 Annotation History Timeline Scrubber & non-destructive restore
//! - H.19 Handwriting Beautify
//! - H.20 Pattern Brushes
//! - H.21 Symmetry axis & mirror strokes
//! - H.23 Searchable Handwriting FTS5 index & search dialog
//! - H.24 Convert Lassoed Handwriting to FreeText / clipboard text
//! - O.4 OCR current page / document to searchable PDF

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::Engine as _;

use ecclesia_core::annot::{Annotation, Shape, Style, page_annotations};
use ecclesia_core::edit::{Change, Operation};
use ecclesia_features::annotate::history::AnnotationTimeline;
use ecclesia_features::annotate::report::{
    ReportConfig, ReportFormat, attach_page_crops, build_report_items, export_csv, export_html,
    export_markdown, export_pdf_summary,
};
use ecclesia_features::handwriting::{
    ConversionTarget, ConvertOptions, HandwritingIndex, HandwritingStroke, OfflineStrokeRecognizer,
    convert_lasso_to_text,
};
use ecclesia_features::ocr::{
    AutoOcrEngine, DEFAULT_TESSERACT_ZIP_URL, ExistingTextPolicy, OcrConfig, TesseractStatus,
    WindowsOcrEngine, discover_tesseract, download_portable_tesseract, ocr_pdf_file,
    resolve_tesseract_in_path, standard_language_packs,
};
use ecclesia_ink::beautify::{BeautifyOptions, LetterNormalization, beautify_ink};
use ecclesia_ink::brushes::{PatternBrush, PatternKind, to_pdf_appearance_stream};
use ecclesia_ink::stroke::InkPoint;
use ecclesia_ink::symmetry::{RadialMode, SymmetryAxis, guide_segments, mirror_stroke};
use ecclesia_mupdf::PagePoint;
use nsh_base::{button, input, theme, toggle};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use super::{AnnotateState, author};
use crate::bookmarks::{caption, field};
use crate::editing::show_message;
use crate::list_dialog::{card, list_dialog};
use crate::settings::{self, Live, write_atomically};
use crate::settings_window::{on_off, segment_of, segment_owned, segmented};
use crate::tabs::{Tone, action_button};

fn collect_all_annotations(state: AnnotateState) -> Vec<Annotation> {
    let Some(document) = state.editing.document() else {
        return Vec::new();
    };
    let Ok(shared) = document.mupdf() else {
        return Vec::new();
    };
    let mupdf = shared.lock().expect("document lock poisoned");
    let count = mupdf.page_count().unwrap_or(0);
    let mut out = Vec::new();
    for page in 0..count {
        if let Ok(annots) = page_annotations(&mupdf, page) {
            out.extend(annots);
        }
    }
    out
}

fn page_ink_annotations(state: AnnotateState, page: usize) -> Vec<Annotation> {
    let Some(document) = state.editing.document() else {
        return Vec::new();
    };
    let Ok(shared) = document.mupdf() else {
        return Vec::new();
    };
    let mupdf = shared.lock().expect("document lock poisoned");
    let selected_ids: Vec<String> = untracked(|| state.selected.get())
        .into_iter()
        .map(|t| t.id)
        .collect();
    let annots = page_annotations(&mupdf, page).unwrap_or_default();
    let filtered: Vec<Annotation> = annots
        .iter()
        .filter(|a| matches!(a.shape, Shape::Ink(_)))
        .filter(|a| selected_ids.is_empty() || selected_ids.contains(&a.id))
        .cloned()
        .collect();
    if filtered.is_empty() {
        annots
            .into_iter()
            .filter(|a| matches!(a.shape, Shape::Ink(_)))
            .collect()
    } else {
        filtered
    }
}

fn to_hw_strokes(annots: &[Annotation]) -> (Vec<HandwritingStroke>, Vec<String>) {
    let mut strokes = Vec::new();
    let mut ids = Vec::new();
    for a in annots {
        if let Shape::Ink(lists) = &a.shape {
            ids.push(a.id.clone());
            for (idx, pts) in lists.iter().enumerate() {
                strokes.push(HandwritingStroke {
                    id: format!("{}-{}", a.id, idx),
                    points: pts.clone(),
                    timestamps_ms: Vec::new(),
                });
            }
        }
    }
    (strokes, ids)
}

impl AnnotateState {
    /// Extracts handwriting strokes from selected Ink annotations (or all Ink annotations) on `page`.
    pub(crate) fn active_page_ink_strokes(self, page: usize) -> Vec<HandwritingStroke> {
        let ink = page_ink_annotations(self, page);
        let (strokes, _) = to_hw_strokes(&ink);
        strokes
    }

    /// Returns the currently highlighted raw text selection or active annotation's quoted text
    /// (falling back to comment contents) for Study tools (Dictionary, Language Learning, Translate).
    pub(crate) fn selected_text_for_study(self) -> Option<String> {
        if let Some(raw) = untracked(|| {
            self.selection_popup
                .with(|anchor| anchor.as_ref().and_then(|a| a.selected_text.clone()))
        }) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        let target = untracked(|| {
            self.selection_popup
                .with(|anchor| anchor.as_ref().and_then(|a| a.annotation.clone()))
                .or_else(|| self.selected.with(|sel| sel.first().cloned()))
                .or_else(|| {
                    self.noting
                        .with(|n| n.as_ref().map(|item| item.target.clone()))
                })
        })?;
        let annotation = self.annotation(&target)?;
        let quote = annotation
            .anchor
            .as_ref()
            .map(|q| q.exact.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| annotation.contents.trim());
        (!quote.is_empty()).then(|| quote.to_owned())
    }

    /// Opens the Annotation Report Export dialog (plan A.26).
    pub(crate) fn open_report(self) {
        self.report_open.set(true);
    }

    /// Opens the Annotation History Timeline Scrubber dialog (plan A.27).
    pub(crate) fn open_history(self) {
        self.history_open.set(true);
    }

    /// Opens the Pattern Brush picker dialog (plan H.20).
    pub(crate) fn open_pattern_brush(self) {
        self.pattern_open.set(true);
    }

    /// Opens the Symmetry settings & mirror action dialog (plan H.21).
    pub(crate) fn open_symmetry(self) {
        self.symmetry_open.set(true);
    }

    /// Opens the Searchable Handwriting dialog (plan H.23).
    pub(crate) fn open_hw_search(self) {
        self.hw_search_open.set(true);
    }

    /// Opens the Convert Handwriting to Text dialog (plan H.24).
    pub(crate) fn open_hw_convert(self) {
        self.hw_convert_open.set(true);
    }

    /// Opens the OCR to Searchable PDF dialog (plan O.4).
    pub(crate) fn open_ocr(self) {
        self.ocr_open.set(true);
    }

    /// Beautifies selected ink annotations (or active page's ink) as one undoable edit (plan H.19).
    pub(crate) fn beautify_ink_selection(self) {
        if !self.editing.can_edit() {
            return;
        }
        let page = untracked(|| self.current_page.get());
        let ink_annots = page_ink_annotations(self, page);
        let mut changes = Vec::new();
        for mut annot in ink_annots {
            let Shape::Ink(ref strokes) = annot.shape else {
                continue;
            };
            let width = annot.style.width.max(1.5);
            let input: Vec<Vec<InkPoint>> = strokes
                .iter()
                .map(|s| {
                    s.iter()
                        .map(|p| InkPoint {
                            x: p.x,
                            y: p.y,
                            width,
                        })
                        .collect()
                })
                .collect();
            let result = beautify_ink(
                &input,
                BeautifyOptions {
                    strength: 0.55,
                    normalization: LetterNormalization::HeightAndSpacing,
                },
            );
            let updated_strokes: Vec<Vec<PagePoint>> = result
                .strokes
                .into_iter()
                .map(|s| {
                    s.into_iter()
                        .map(|p| PagePoint { x: p.x, y: p.y })
                        .collect()
                })
                .collect();
            annot.shape = Shape::Ink(updated_strokes);
            changes.push(Change::UpdateAnnotation(annot));
        }
        if changes.is_empty() {
            show_message(t!("command.beautify_ink"), t!("ink_tools.beautify.empty"));
        } else {
            self.editing
                .apply(&Operation::new(t!("command.beautify_ink"), changes));
        }
    }

    /// Mirrors selected ink strokes across the active symmetry axis (plan H.21).
    pub(crate) fn apply_symmetry_to_selection(self, axis: SymmetryAxis) {
        if !self.editing.can_edit() {
            return;
        }
        let page = untracked(|| self.current_page.get());
        let ink_annots = page_ink_annotations(self, page);
        let mut changes = Vec::new();
        for annot in ink_annots {
            let Shape::Ink(ref strokes) = annot.shape else {
                continue;
            };
            let width = annot.style.width.max(1.5);
            let mut mirrored_groups = Vec::new();
            for s in strokes {
                let pts: Vec<InkPoint> = s
                    .iter()
                    .map(|p| InkPoint {
                        x: p.x,
                        y: p.y,
                        width,
                    })
                    .collect();
                let m = mirror_stroke(&pts, axis);
                for copy in m.copies {
                    mirrored_groups.push(
                        copy.into_iter()
                            .map(|p| PagePoint { x: p.x, y: p.y })
                            .collect(),
                    );
                }
            }
            if !mirrored_groups.is_empty() {
                let copy_annot = Annotation::new(
                    annot.page,
                    Shape::Ink(mirrored_groups),
                    annot.style,
                    &annot.author,
                );
                changes.push(Change::CreateAnnotation(copy_annot));
            }
        }
        if !changes.is_empty() {
            self.editing
                .apply(&Operation::new(t!("command.symmetry"), changes));
        }
    }
}

/// Dialog: Export Annotation Report (Markdown, HTML, CSV, PDF summary) (plan A.26).
pub(crate) fn report_export_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.report_open.set(false);
    let format_idx = signal(0_u8); // 0=Markdown, 1=HTML, 2=CSV, 3=PDF
    let include_crops = signal(false);
    let status = signal(String::new());

    let export_action = move || {
        let Some(doc) = state.editing.document() else {
            return;
        };
        let path = doc.path().to_path_buf();
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Document")
            .to_owned();
        let fmt = match untracked(|| format_idx.get()) {
            1 => ReportFormat::Html,
            2 => ReportFormat::Csv,
            3 => ReportFormat::Pdf,
            _ => ReportFormat::Markdown,
        };
        let crops = untracked(|| include_crops.get());
        let config = ReportConfig {
            title,
            file_path: path.clone(),
            filter: None,
            include_crops: crops,
        };
        let annots = collect_all_annotations(state);
        let mut items = build_report_items(&annots, &config);
        if crops && let Ok(shared) = doc.mupdf() {
            let mupdf = shared.lock().expect("document lock poisoned");
            attach_page_crops(&mupdf, &annots, &mut items, 120);
        }

        let (ext, bytes_res): (&str, Result<Vec<u8>, String>) = match fmt {
            ReportFormat::Markdown => ("md", Ok(export_markdown(&config, &items).into_bytes())),
            ReportFormat::Html => ("html", Ok(export_html(&config, &items).into_bytes())),
            ReportFormat::Csv => ("csv", Ok(export_csv(&items).into_bytes())),
            ReportFormat::Pdf => (
                "pdf",
                export_pdf_summary(&config, &items).map_err(|e| e.to_string()),
            ),
            _ => ("md", Ok(export_markdown(&config, &items).into_bytes())),
        };
        let bytes = match bytes_res {
            Ok(b) => b,
            Err(err) => {
                status.set(err);
                return;
            }
        };
        let dialog = SaveDialog::new()
            .title(t!("command.annotation_report"))
            .filter(FileFilter::new(t!("command.annotation_report"), [ext]));
        let answer = pick_save_path(dialog);
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, &bytes).is_ok()
            {
                close();
            }
        });
    };

    let body = view()
        .w(px(500.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.annotation_report"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(caption("annotate.report.format"))
        .child(
            segmented()
                .child(segment_of(
                    move || String::from("Markdown"),
                    move || format_idx.get() == 0,
                    move || format_idx.set(0),
                ))
                .child(segment_of(
                    move || String::from("HTML"),
                    move || format_idx.get() == 1,
                    move || format_idx.set(1),
                ))
                .child(segment_of(
                    move || String::from("CSV"),
                    move || format_idx.get() == 2,
                    move || format_idx.set(2),
                ))
                .child(segment_of(
                    move || String::from("PDF"),
                    move || format_idx.get() == 3,
                    move || format_idx.set(3),
                )),
        )
        .child(segment_of(
            move || t!("annotate.report.include_crops"),
            move || include_crops.get(),
            move || include_crops.update(|v| *v = !*v),
        ))
        .child(dynamic(move || {
            let s = status.get();
            if s.is_empty() {
                view()
            } else {
                view().child(
                    text(s)
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                )
            }
        }))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button(
                    "annotate.report.export",
                    export_action,
                )),
        );
    list_dialog(t!("command.annotation_report"), close, card(body))
}

/// Computes the exact `<16-hex-fnv1a>.oplog` filename used by `ecclesia_core::document::Document`
/// (`FileId::path_key()` over the document's canonical path).
fn oplog_filename_for_canonical_path(canonical_path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in canonical_path.as_os_str().as_encoded_bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}.oplog")
}

/// Resolves the active document's own `.oplog` file from the app's configured oplog folder
/// (`settings::folder()/oplog`) or the fallback temporary oplog folder (`temp_dir()/ecclesiapdf-oplog`).
fn oplog_path_for_document(doc: &ecclesia_core::document::Document) -> Option<PathBuf> {
    let filename = oplog_filename_for_canonical_path(doc.id().path());
    if let Some(app_dir) = settings::folder() {
        let candidate = app_dir.join("oplog").join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let temp_candidate = std::env::temp_dir()
        .join("ecclesiapdf-oplog")
        .join(&filename);
    temp_candidate.is_file().then_some(temp_candidate)
}

/// Dialog: Annotation History Timeline Scrubber & non-destructive restore (plan A.27).
pub(crate) fn history_timeline_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.history_open.set(false);
    let timeline = stored(None::<AnnotationTimeline>);
    let selected_step = signal(0_usize);
    let entries_len = signal(0_usize);
    let status = signal(String::new());

    if let Some(doc) = state.editing.document()
        && let Some(oplog_path) = oplog_path_for_document(&doc)
    {
        match AnnotationTimeline::from_file(&oplog_path, &[]) {
            Ok(tl) => {
                let len = tl.entries().len();
                entries_len.set(len);
                selected_step.set(len);
                timeline.with(|slot| *slot = Some(tl));
            }
            Err(err) => status.set(err.to_string()),
        }
    }

    let restore_selected = move || {
        let step = untracked(|| selected_step.get());
        let current = collect_all_annotations(state);
        let op = timeline.with(|slot| {
            let tl = slot.as_ref()?;
            let ts = tl
                .entries()
                .get(step.saturating_sub(1))
                .map_or(0, |e| e.timestamp_ms);
            tl.restore_document_at_time(&current, ts)
        });
        if let Some(op) = op {
            state.editing.apply(&op);
            close();
        } else {
            status.set(t!("annotate.history.no_diff"));
        }
    };

    let body = view()
        .w(px(560.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.annotation_history"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            crate::scroll_bar::popup_scroll(dynamic(move || {
                let count = entries_len.get();
                if count == 0 {
                    return view().p_3().child(
                        text(move || t!("annotate.history.empty"))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    );
                }
                timeline.with(|slot| {
                    let Some(tl) = slot.as_ref() else {
                        return view();
                    };
                    tl.entries()
                        .iter()
                        .enumerate()
                        .fold(view().gap_1(), |col, (idx, e)| {
                            let step_no = idx + 1;
                            let label =
                                format!("#{}: {} ({})", step_no, e.name, e.affected_ids.len());
                            col.child(segment_owned(
                                label,
                                move || selected_step.get() == step_no,
                                move || selected_step.set(step_no),
                            ))
                        })
                })
            }))
            .max_h(px(240.0)),
        )
        .child(dynamic(move || {
            let s = status.get();
            if s.is_empty() {
                view()
            } else {
                view().child(
                    text(s)
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                )
            }
        }))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("ink_tools.done", Tone::Plain, close))
                .child(crate::shell::primary_button(
                    "annotate.history.restore",
                    restore_selected,
                )),
        );
    list_dialog(t!("command.annotation_history"), close, card(body))
}

/// Dialog: Pattern Brushes picker & preview (plan H.20).
pub(crate) fn pattern_brush_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.pattern_open.set(false);
    let kind_idx = signal(0_u8);
    let preview_stream = signal(String::new());

    let update_preview = move || {
        let kind = match untracked(|| kind_idx.get()) {
            1 => PatternKind::Dashes,
            2 => PatternKind::Crosshatch,
            3 => PatternKind::Zigzag,
            4 => PatternKind::Chain,
            5 => PatternKind::Stars,
            _ => PatternKind::Dots,
        };
        let brush = PatternBrush::new(kind);
        let sample = vec![
            InkPoint {
                x: 20.0,
                y: 20.0,
                width: 4.0,
            },
            InkPoint {
                x: 120.0,
                y: 20.0,
                width: 4.0,
            },
        ];
        if let Ok(stream) = to_pdf_appearance_stream(&sample, &brush, 792.0) {
            preview_stream.set(stream.lines().take(3).collect::<Vec<_>>().join(" "));
        }
    };
    update_preview();

    let body = view()
        .w(px(500.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.pattern_brush"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            segmented()
                .child(segment_of(
                    move || t!("ink_tools.pattern.dots"),
                    move || kind_idx.get() == 0,
                    move || {
                        kind_idx.set(0);
                        update_preview();
                    },
                ))
                .child(segment_of(
                    move || t!("ink_tools.pattern.dashes"),
                    move || kind_idx.get() == 1,
                    move || {
                        kind_idx.set(1);
                        update_preview();
                    },
                ))
                .child(segment_of(
                    move || t!("ink_tools.pattern.crosshatch"),
                    move || kind_idx.get() == 2,
                    move || {
                        kind_idx.set(2);
                        update_preview();
                    },
                ))
                .child(segment_of(
                    move || t!("ink_tools.pattern.zigzag"),
                    move || kind_idx.get() == 3,
                    move || {
                        kind_idx.set(3);
                        update_preview();
                    },
                ))
                .child(segment_of(
                    move || t!("ink_tools.pattern.chain"),
                    move || kind_idx.get() == 4,
                    move || {
                        kind_idx.set(4);
                        update_preview();
                    },
                ))
                .child(segment_of(
                    move || t!("ink_tools.pattern.stars"),
                    move || kind_idx.get() == 5,
                    move || {
                        kind_idx.set(5);
                        update_preview();
                    },
                )),
        )
        .child(
            text(move || preview_stream.get())
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .child(crate::shell::primary_button("ink_tools.done", close)),
        );
    list_dialog(t!("command.pattern_brush"), close, card(body))
}

/// Dialog: Symmetry axis & mirror strokes tool (plan H.21).
pub(crate) fn symmetry_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.symmetry_open.set(false);
    let axis_idx = signal(0_u8); // 0=Vertical, 1=Horizontal, 2=Cross, 3=Radial6

    let apply = move || {
        let axis = match untracked(|| axis_idx.get()) {
            1 => SymmetryAxis::Horizontal { y: 396.0 },
            2 => SymmetryAxis::Cross { x: 306.0, y: 396.0 },
            3 => SymmetryAxis::Radial {
                center: ecclesia_ink::erase::Point { x: 306.0, y: 396.0 },
                spokes: 6,
                mode: RadialMode::Kaleidoscope,
            },
            _ => SymmetryAxis::Vertical { x: 306.0 },
        };
        let _guides = guide_segments(axis, 612.0, 792.0);
        state.apply_symmetry_to_selection(axis);
        close();
    };

    let body = view()
        .w(px(460.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.symmetry"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            segmented()
                .child(segment_of(
                    move || t!("ink_tools.symmetry.vertical"),
                    move || axis_idx.get() == 0,
                    move || axis_idx.set(0),
                ))
                .child(segment_of(
                    move || t!("ink_tools.symmetry.horizontal"),
                    move || axis_idx.get() == 1,
                    move || axis_idx.set(1),
                ))
                .child(segment_of(
                    move || t!("ink_tools.symmetry.cross"),
                    move || axis_idx.get() == 2,
                    move || axis_idx.set(2),
                ))
                .child(segment_of(
                    move || t!("ink_tools.symmetry.radial"),
                    move || axis_idx.get() == 3,
                    move || axis_idx.set(3),
                )),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button("ink_tools.apply", apply)),
        );
    list_dialog(t!("command.symmetry"), close, card(body))
}

/// Dialog: Searchable Handwriting FTS5 search & page jump (plan H.23).
pub(crate) fn handwriting_search_dialog(
    state: AnnotateState,
    go_to: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let close = move || state.hw_search_open.set(false);
    let query = signal(String::new());
    let hits = signal(Vec::<(usize, String)>::new());
    let status = signal(String::new());

    let run_index_and_search = move || {
        let Some(doc) = state.editing.document() else {
            return;
        };
        let doc_id = doc.path().to_string_lossy().into_owned();
        let mut idx = match settings::folder() {
            Some(dir) => ecclesia_store::rusqlite::Connection::open(dir.join("handwriting.sqlite"))
                .map_err(ecclesia_features::handwriting::IndexError::from)
                .and_then(HandwritingIndex::from_connection),
            None => HandwritingIndex::in_memory(),
        }
        .unwrap_or_else(|_| HandwritingIndex::in_memory().expect("in-memory sqlite"));
        let recognizer = OfflineStrokeRecognizer::new();
        let page = untracked(|| state.current_page.get());
        let ink = page_ink_annotations(state, page);
        let (strokes, _) = to_hw_strokes(&ink);
        if !strokes.is_empty() {
            let _ = idx.index_page(&doc_id, page, &strokes, &recognizer, "en");
        }
        let q = untracked(|| query.get());
        match idx.search(&q, Some(&doc_id)) {
            Ok(found) => {
                status.set(t!("library.hits_count", count = found.len()));
                hits.set(
                    found
                        .into_iter()
                        .take(30)
                        .map(|h| (h.page, h.word))
                        .collect(),
                );
            }
            Err(err) => status.set(err.to_string()),
        }
    };

    let body = view()
        .w(px(500.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.handwriting_search"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(
                    field(input().value(move || query.get()))
                        .flex_1()
                        .on_change(move |s: &str| query.set(s.to_owned()))
                        .placeholder(t!("ink_tools.hw_search.placeholder"))
                        .label(t!("command.handwriting_search"))
                        .auto_focus(true),
                )
                .child(crate::shell::primary_button(
                    "library.search.run",
                    run_index_and_search,
                )),
        )
        .child(
            text(move || status.get())
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            crate::scroll_bar::popup_scroll(dynamic(move || {
                hits.get()
                    .into_iter()
                    .fold(view().gap_1(), |col, (pg, word)| {
                        let label = format!("p. {}: {}", pg + 1, word);
                        let a11y = label.clone();
                        col.child(
                            nsh_base::button()
                                .accessibility_label(a11y)
                                .h(px(28.0))
                                .px_2()
                                .rounded(px(6.0))
                                .hover(|s| s.bg(move || theme().muted))
                                .on_press(move || {
                                    close();
                                    go_to(pg);
                                })
                                .child(
                                    text(label)
                                        .text_size(px(12.0))
                                        .text_color(move || theme().foreground),
                                ),
                        )
                    })
            }))
            .max_h(px(200.0)),
        )
        .child(view().flex_row().justify_end().child(action_button(
            "ink_tools.done",
            Tone::Plain,
            close,
        )));
    list_dialog(t!("command.handwriting_search"), close, card(body))
}

/// Dialog: Convert Lassoed Handwriting to FreeText or Clipboard Text (plan H.24).
pub(crate) fn handwriting_convert_dialog(state: AnnotateState) -> impl IntoElement {
    let close = move || state.hw_convert_open.set(false);
    let preview = signal(String::new());
    let replace_ink = signal(true);

    let run_recognize = move || {
        let page = untracked(|| state.current_page.get());
        let ink = page_ink_annotations(state, page);
        let (strokes, ids) = to_hw_strokes(&ink);
        if strokes.is_empty() {
            preview.set(t!("ink_tools.hw_convert.empty"));
            return;
        }
        let recognizer = OfflineStrokeRecognizer::new();
        let target = if untracked(|| replace_ink.get()) {
            ConversionTarget::ReplaceWithFreeText
        } else {
            ConversionTarget::CopyTextOnly
        };
        let auth = author();
        let opts = ConvertOptions {
            page,
            lang: "en",
            target,
            style: Style::default(),
            author: &auth,
        };
        match convert_lasso_to_text(&strokes, &ids, &recognizer, opts) {
            Ok(outcome) => {
                preview.set(outcome.text.clone());
                if let Some(op) = outcome.operation {
                    state.editing.apply(&op);
                    close();
                } else if !outcome.text.is_empty() {
                    drop(set_clipboard_text(outcome.text));
                }
            }
            Err(err) => preview.set(err.to_string()),
        }
    };

    let body = view()
        .w(px(480.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.handwriting_to_text"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            segmented()
                .child(segment_of(
                    move || t!("ink_tools.hw_convert.replace"),
                    move || replace_ink.get(),
                    move || replace_ink.set(true),
                ))
                .child(segment_of(
                    move || t!("ink_tools.hw_convert.copy_only"),
                    move || !replace_ink.get(),
                    move || replace_ink.set(false),
                )),
        )
        .child(
            text(move || preview.get())
                .text_size(px(13.0))
                .text_color(move || theme().foreground),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button(
                    "ink_tools.hw_convert.run",
                    run_recognize,
                )),
        );
    list_dialog(t!("command.handwriting_to_text"), close, card(body))
}

/// `settings.toml` key persisting a user-chosen Tesseract folder or `tesseract.exe` path.
pub(crate) const OCR_TESSERACT_PATH_KEY: &str = "ocr_tesseract_path";

/// Managed directory where EcclesiaPDF extracts its on-demand portable Tesseract OCR download.
#[must_use]
pub(crate) fn managed_tesseract_dir() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf"))
        .join("ocr")
        .join("tesseract")
}

/// Reads any custom Tesseract folder or executable path configured in `settings.toml`.
#[must_use]
pub(crate) fn configured_tesseract_path(live: Live) -> Option<PathBuf> {
    live.read(|s| {
        s.text(OCR_TESSERACT_PATH_KEY)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    })
}

/// Detects the active Tesseract installation across custom path, managed folder, PATH, and standard OS paths.
#[must_use]
pub(crate) fn current_tesseract_status(live: Live) -> TesseractStatus {
    let custom = configured_tesseract_path(live);
    let managed = managed_tesseract_dir();
    discover_tesseract(custom.as_deref(), Some(&managed))
}

fn validate_tesseract_path(picked: &Path) -> Result<TesseractStatus, String> {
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

/// Formats a concise one-line summary of [`TesseractStatus`] for dialogs and tool panels.
#[must_use]
pub(crate) fn format_tesseract_status(status: &TesseractStatus) -> String {
    if status.available {
        let exe = status
            .executable
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "tesseract".to_owned());
        let ver = status.version.as_deref().unwrap_or("Tesseract OCR");
        format!("Tesseract ready ({}): {ver} [{exe}]", status.source.label())
    } else if cfg!(windows) {
        "Built-in Windows OCR ready. Tesseract is optional for extra language packs.".to_owned()
    } else {
        "Tesseract OCR not detected. Download portable Tesseract or locate a folder containing tesseract.".to_owned()
    }
}

const OCR_DISCLOSURE_DOWN_SVG: &[u8] = include_bytes!("../../assets/icons/triangle-down.svg");
const OCR_DISCLOSURE_RIGHT_SVG: &[u8] = include_bytes!("../../assets/icons/triangle-right.svg");

fn ocr_disclosure_down_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(OCR_DISCLOSURE_DOWN_SVG)
        )
    })
    .clone()
}

fn ocr_disclosure_right_src() -> String {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| {
        format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(OCR_DISCLOSURE_RIGHT_SVG)
        )
    })
    .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsOcrAvailability {
    Ready,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrStatusTone {
    Ready,
    Pending,
    Unavailable,
}

fn ocr_status_dot_color(tone: OcrStatusTone) -> AdaptiveColor {
    match tone {
        OcrStatusTone::Ready => AdaptiveColor {
            light: Hsla::from(rgb(0x10_B981)),
            dark: Hsla::from(rgb(0x34_D399)),
        },
        OcrStatusTone::Pending => theme().muted_foreground,
        OcrStatusTone::Unavailable => AdaptiveColor {
            light: Hsla::from(rgb(0xD9_7706)),
            dark: Hsla::from(rgb(0xFB_BF24)),
        },
    }
}

fn ocr_language_chip_label(code: &str, display_name: &str) -> String {
    match code {
        "chi_sim" => "Chinese (Simp.)".to_owned(),
        "chi_tra" => "Chinese (Trad.)".to_owned(),
        _ => display_name.to_owned(),
    }
}

fn ocr_language_chip(
    label: String,
    a11y_label: String,
    chosen: impl Fn() -> bool + Copy + 'static,
    choose: impl Fn() + 'static,
) -> impl IntoElement {
    toggle()
        .pressed(chosen)
        .accessibility_label(a11y_label)
        .on_change(move |_: &bool| choose())
        .cursor_pointer()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if chosen() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if chosen() {
                theme().primary
            } else {
                theme().background
            }
        })
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .items_center()
        .justify_center()
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if chosen() {
                        theme().primary_foreground
                    } else {
                        theme().foreground
                    }
                }),
        )
}

fn ocr_secondary_button(
    label: impl Fn() -> String + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(untracked(label))
        .disabled(disabled)
        .busy(disabled)
        .on_press(on_press)
        .cursor_pointer()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .items_center()
        .justify_center()
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if disabled() {
                        theme().muted_foreground
                    } else {
                        theme().foreground
                    }
                }),
        )
}

/// Dialog: OCR to Searchable PDF (plan O.4).
pub(crate) fn ocr_dialog(
    state: AnnotateState,
    reload_path: impl Fn(PathBuf) + Copy + 'static,
) -> impl IntoElement {
    let close = move || state.ocr_open.set(false);
    let live = state.live;
    let lang_idx = signal(0_usize);
    let skip_text = signal(true);
    let status = signal(String::new());
    let tess_probe: Signal<Option<TesseractStatus>> = signal(None);
    let win_ocr_probe: Signal<Option<WindowsOcrAvailability>> = signal(if cfg!(windows) {
        None
    } else {
        Some(WindowsOcrAvailability::Unavailable)
    });
    let probing = signal(false);
    let downloading = signal(false);
    let setup_open = signal(false);
    let packs = standard_language_packs();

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
                        WindowsOcrAvailability::Ready
                    } else {
                        WindowsOcrAvailability::Unavailable
                    }
                } else {
                    WindowsOcrAvailability::Unavailable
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

    // Populate the OCR engine status cache asynchronously on first open without blocking UI render.
    refresh_probe();

    let download_tess = move || {
        if downloading.get_untracked() {
            return;
        }
        downloading.set(true);
        status.set("Downloading portable Tesseract OCR from GitHub...".to_owned());
        let managed = managed_tesseract_dir();
        spawn(async move {
            let res = blocking(move || {
                download_portable_tesseract(DEFAULT_TESSERACT_ZIP_URL, &managed)
                    .map_err(|e| e.to_string())
            })
            .await;
            let _ = downloading.try_set(false);
            match res {
                Ok(Ok(info)) => {
                    let msg = format_tesseract_status(&info);
                    let _ = tess_probe.try_set(Some(info));
                    let _ = status.try_set(msg);
                }
                Ok(Err(err)) => {
                    let _ = status.try_set(format!("Tesseract download failed: {err}"));
                }
                Err(err) => {
                    let _ = status.try_set(format!("Tesseract download failed: {err}"));
                }
            }
        });
    };

    let locate_folder = move || {
        let pick =
            pick_paths(OpenDialog::folders().title("Select Folder Containing tesseract.exe"));
        spawn(async move {
            let Ok(Some(dirs)) = pick.await else {
                return;
            };
            let Some(dir) = dirs.into_iter().next() else {
                return;
            };
            let probe_dir = dir.clone();
            match blocking(move || validate_tesseract_path(&probe_dir)).await {
                Ok(Ok(info)) => {
                    let stored = dir.to_string_lossy().into_owned();
                    live.change(|s| s.set_text(OCR_TESSERACT_PATH_KEY, Some(&stored)));
                    let msg = format_tesseract_status(&info);
                    let _ = tess_probe.try_set(Some(info));
                    let _ = status.try_set(msg);
                }
                Ok(Err(err)) => {
                    let _ = status.try_set(err);
                }
                Err(err) => {
                    let _ = status.try_set(err.to_string());
                }
            }
        });
    };

    let run_ocr = move || {
        let Some(doc) = state.editing.document() else {
            return;
        };
        let src = doc.path().to_path_buf();
        let all_packs = standard_language_packs();
        let lang = all_packs
            .get(untracked(|| lang_idx.get()))
            .map_or("eng", |p| p.code.as_str())
            .to_owned();
        let policy = if untracked(|| skip_text.get()) {
            ExistingTextPolicy::SkipPagesWithText
        } else {
            ExistingTextPolicy::ForceAllPages
        };
        let out_path = src.with_extension("ocr.pdf");
        let custom = configured_tesseract_path(live);
        let managed = managed_tesseract_dir();
        let cfg = OcrConfig {
            languages: vec![lang],
            existing_text: policy,
            ..OcrConfig::default()
        };
        status.set(t!("ocr.running"));
        spawn(async move {
            let out_open = out_path.clone();
            let res = blocking(move || {
                let engine = AutoOcrEngine::with_discovered(custom.as_deref(), Some(&managed));
                ocr_pdf_file(&src, &out_path, &engine, &cfg)
            })
            .await;
            match res {
                Ok(Ok(report)) => {
                    let _ = status.try_set(t!(
                        "ocr.done",
                        ocr = report.pages_ocred,
                        skipped = report.page_count.saturating_sub(report.pages_ocred)
                    ));
                    close();
                    reload_path(out_open);
                }
                Ok(Err(err)) => {
                    let _ = status.try_set(err.to_string());
                }
                Err(err) => {
                    let _ = status.try_set(err.to_string());
                }
            }
        });
    };

    let status_card = dynamic(move || {
        let probe = tess_probe.get();
        let win = win_ocr_probe.get();

        let (tone, headline, detail) = match probe {
            None => (
                OcrStatusTone::Pending,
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
                    OcrStatusTone::Ready,
                    t!("ocr.status.tesseract_ready", source = info.source.label()),
                    format!("{ver} [{exe}]"),
                )
            }
            Some(_) if matches!(win, Some(WindowsOcrAvailability::Ready)) => (
                OcrStatusTone::Ready,
                t!("ocr.status.windows_ready"),
                t!("ocr.status.windows_detail"),
            ),
            Some(_) => (
                OcrStatusTone::Unavailable,
                t!("ocr.status.not_detected"),
                t!("ocr.status.not_detected_detail"),
            ),
        };

        view()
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
                                    .bg(move || ocr_status_dot_color(tone)),
                            )
                            .child(
                                text(headline)
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                            ),
                    )
                    .child(ocr_secondary_button(
                        move || {
                            if probing.get() {
                                t!("ocr.status.refreshing")
                            } else {
                                t!("ocr.status.refresh")
                            }
                        },
                        move || probing.get(),
                        refresh_probe,
                    )),
            )
            .child(
                text(detail)
                    .text_size(px(11.5))
                    .text_color(move || theme().muted_foreground),
            )
            .into_element()
    });

    let language_grid = packs.iter().enumerate().fold(
        view().w_full().flex_row().flex_wrap().gap(px(6.0)),
        |grid, (idx, pack)| {
            let short_label = ocr_language_chip_label(&pack.code, &pack.display_name);
            let a11y_label = pack.display_name.clone();
            grid.child(ocr_language_chip(
                short_label,
                a11y_label,
                move || lang_idx.get() == idx,
                move || lang_idx.set(idx),
            ))
        },
    );

    let skip_pages_row = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap_3()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(move || t!("ocr.skip_text_pages"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("ocr.skip_text_pages_hint"))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(on_off(
            "ocr.skip_text_pages",
            move || skip_text.get(),
            move |checked| skip_text.set(checked),
        ));

    let disclosure_icon = dynamic(move || {
        let open = setup_open.get();
        let (src, w, h) = if open {
            (ocr_disclosure_down_src(), 9.0, 7.0)
        } else {
            (ocr_disclosure_right_src(), 7.0, 9.0)
        };
        view()
            .w(px(12.0))
            .h(px(12.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(
                image(src)
                    .w(px(w))
                    .h(px(h))
                    .object_fit(ResizeMode::Contain)
                    .tint_color(move || theme().muted_foreground)
                    .accessibility_elements_hidden(true),
            )
            .into_element()
    });

    let tesseract_disclosure = view()
        .w_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().secondary)
        .overflow_hidden()
        .child(
            button()
                .accessibility_label(t!("ocr.setup.disclosure"))
                .expanded(move || Some(setup_open.get()))
                .on_press(move || setup_open.update(|v| *v = !*v))
                .cursor_pointer()
                .w_full()
                .h(px(34.0))
                .px(px(10.0))
                .flex_row()
                .items_center()
                .gap_2()
                .hover(|s| s.bg(move || theme().accent))
                .active(|s| s.opacity(0.8))
                .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                .child(disclosure_icon)
                .child(
                    text(move || t!("ocr.setup.disclosure"))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                ),
        )
        .child(when(
            move || setup_open.get(),
            move || {
                view()
                    .w_full()
                    .px(px(10.0))
                    .py(px(10.0))
                    .gap_2()
                    .border_t_1()
                    .border_t_color(move || theme().border)
                    .child(
                        text(move || t!("ocr.setup.hint"))
                            .text_size(px(11.5))
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(ocr_secondary_button(
                                move || {
                                    if downloading.get() {
                                        t!("ocr.setup.downloading")
                                    } else if tess_probe
                                        .with(|p| p.as_ref().is_some_and(|info| info.available))
                                    {
                                        t!("ocr.setup.redownload")
                                    } else {
                                        t!("ocr.setup.download")
                                    }
                                },
                                move || downloading.get(),
                                download_tess,
                            ))
                            .child(ocr_secondary_button(
                                move || t!("ocr.setup.locate_folder"),
                                move || false,
                                locate_folder,
                            )),
                    )
            },
        ));

    let body = view()
        .w(px(540.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.ocr_document"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(status_card)
        .child(caption("ocr.language"))
        .child(language_grid)
        .child(skip_pages_row)
        .child(tesseract_disclosure)
        .child(dynamic(move || {
            let s = status.get();
            if s.is_empty() {
                view()
            } else {
                view().child(
                    text(s)
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                )
            }
        }))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button("ocr.run", run_ocr)),
        );
    list_dialog(t!("command.ocr_document"), close, card(body))
}

#[cfg(test)]
mod tests {
    use ecclesia_features::ocr::TesseractSource;

    use super::*;

    #[test]
    fn oplog_filename_matches_core_fnv1a_path_key() {
        assert_eq!(
            oplog_filename_for_canonical_path(Path::new("a")),
            "af63dc4c8601ec8c.oplog"
        );
    }

    #[test]
    fn ocr_language_chip_labels_cover_all_14_standard_packs() {
        let packs = standard_language_packs();
        assert_eq!(packs.len(), 14);
        let codes: Vec<&str> = packs.iter().map(|p| p.code.as_str()).collect();
        assert_eq!(
            codes,
            vec![
                "eng", "deu", "fra", "spa", "ita", "por", "nld", "pol", "rus", "jpn", "kor",
                "chi_sim", "chi_tra", "ara"
            ]
        );
        for pack in &packs {
            let label = ocr_language_chip_label(&pack.code, &pack.display_name);
            assert!(!label.is_empty(), "empty label for {}", pack.code);
        }
        assert_eq!(
            ocr_language_chip_label("chi_sim", "Chinese (Simplified)"),
            "Chinese (Simp.)"
        );
        assert_eq!(
            ocr_language_chip_label("chi_tra", "Chinese (Traditional)"),
            "Chinese (Trad.)"
        );
    }

    #[test]
    fn format_tesseract_status_leads_with_windows_ocr_when_absent() {
        let absent = TesseractStatus {
            available: false,
            executable: None,
            tessdata_dir: None,
            source: TesseractSource::NotFound,
            version: None,
        };
        let msg = format_tesseract_status(&absent);
        if cfg!(windows) {
            assert!(
                msg.contains("Built-in Windows OCR ready"),
                "unexpected status on Windows: {msg}"
            );
        } else {
            assert!(
                msg.contains("Tesseract OCR not detected"),
                "unexpected status on non-Windows: {msg}"
            );
        }

        let present = TesseractStatus {
            available: true,
            executable: Some(PathBuf::from("tesseract")),
            tessdata_dir: None,
            source: TesseractSource::SystemPath,
            version: Some("tesseract 5.4.0".to_owned()),
        };
        assert!(format_tesseract_status(&present).contains("Tesseract ready (System PATH)"));
    }
}
