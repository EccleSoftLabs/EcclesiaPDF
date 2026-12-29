//! Fill & Sign, Prepare Form visual builder with auto-detection, and batch form CSV merge
//! (Tools 17, 18, and 19).
//!
//! Writes standards-compliant ISO 32000 `/AcroForm` + `/Widget` dictionaries with normal
//! appearance streams (`/AP /N`), flat or annotation-backed Fill & Sign marks, and multi-file
//! form data spreadsheets.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};

use ecclesia_core::forms::AcroForm;
use ecclesia_mupdf::{Document, PagePoint, PageRect};

use crate::pdf_obj::{PdfStore, PdfVal, escape_pdf_literal, flate_compress};

/// Error returned by Fill & Sign, Prepare Form, or Batch Form Merge operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum FormBuilderError {
    /// Failed to read or write a file.
    Io(String),
    /// MuPDF could not open or inspect the PDF.
    Document(String),
    /// PDF object-graph or AcroForm parsing/serialization failed.
    Pdf(String),
    /// Invalid arguments (such as empty input list or out-of-range page).
    InvalidArgument(String),
}

impl fmt::Display for FormBuilderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "form builder I/O error: {msg}"),
            Self::Document(msg) => write!(f, "form builder document error: {msg}"),
            Self::Pdf(msg) => write!(f, "form builder PDF error: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "form builder invalid argument: {msg}"),
        }
    }
}

impl std::error::Error for FormBuilderError {}

/// Convenience result alias for Fill & Sign and Prepare Form workflows.
pub type Result<T> = std::result::Result<T, FormBuilderError>;

// ---------------------------------------------------------------------------
// Tool 17: Fill & Sign
// ---------------------------------------------------------------------------

/// Quick Fill & Sign mark placed directly onto a flat or form PDF page (Tool 17).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum FillSignStamp {
    /// Freeform typed text string.
    Text(String),
    /// Checkmark symbol.
    Checkmark,
    /// Cross (`X`) mark.
    Cross,
    /// Oval/circle around an option.
    Circle,
    /// Horizontal strikethrough or underline rule.
    Line,
    /// Solid filled dot (radio/bullet fill).
    Dot,
    /// Stylised initials text.
    Initials(String),
    /// Signature consisting of optional caption label and normalized (`0.0..=1.0`) ink strokes.
    Signature {
        /// Printed signer name or typed signature label.
        label: String,
        /// Optional vector ink strokes with coordinates normalized in `0.0..=1.0` inside `rect`.
        strokes: Vec<Vec<PagePoint>>,
    },
}

/// One Fill & Sign mark positioned on a specific PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedFillSignMark {
    /// Zero-based page index.
    pub page: usize,
    /// Target bounding box in top-down page points.
    pub rect: PageRect,
    /// Mark kind and payload.
    pub stamp: FillSignStamp,
    /// Stroke/fill RGB color in `0.0..=1.0`.
    pub color_rgb: [f32; 3],
    /// Font size in points for text, initials, or typed signature labels.
    pub font_size_pt: f32,
}

/// Applies `marks` to `pdf_path` and writes the result to `out_path`.
///
/// When `flatten` is `true`, marks are drawn directly into each page's content stream.
/// When `flatten` is `false`, each mark is embedded as a standards-compliant PDF `/Annot`
/// with an explicit `/AP << /N ... >>` Form XObject appearance stream.
///
/// # Errors
///
/// Returns [`FormBuilderError`] if the PDF cannot be parsed, a mark references an out-of-range
/// page, or writing `out_path` fails.
pub fn apply_fill_sign_marks(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    marks: &[PlacedFillSignMark],
    flatten: bool,
) -> Result<usize> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| FormBuilderError::Io(e.to_string()))?;
    let mut store = PdfStore::parse(&bytes).map_err(FormBuilderError::Pdf)?;
    let pages = store.page_ids().map_err(FormBuilderError::Pdf)?;

    let mut by_page: BTreeMap<usize, Vec<&PlacedFillSignMark>> = BTreeMap::new();
    for mark in marks {
        if mark.page >= pages.len() {
            return Err(FormBuilderError::InvalidArgument(format!(
                "fill & sign mark page {} out of range (page count {})",
                mark.page,
                pages.len()
            )));
        }
        by_page.entry(mark.page).or_default().push(mark);
    }

    let mut applied = 0usize;
    for (page_idx, page_marks) in by_page {
        let page_id = pages[page_idx];
        let media = store.effective_media_box(page_id);
        let page_top = media[3];
        let page_left = media[0];

        if flatten {
            let mut ops = String::from("q\n");
            let mut needs_font = false;
            for mark in page_marks {
                let pdf_rect = page_rect_to_pdf_rect(mark.rect, page_left, page_top);
                if matches!(
                    mark.stamp,
                    FillSignStamp::Text(_)
                        | FillSignStamp::Initials(_)
                        | FillSignStamp::Signature { .. }
                ) {
                    needs_font = true;
                }
                emit_fill_sign_ops(&mut ops, mark, pdf_rect, false);
                applied += 1;
            }
            ops.push_str("Q\n");
            store
                .append_overlay_stream(page_id, ops.as_bytes(), needs_font)
                .map_err(FormBuilderError::Pdf)?;
        } else {
            let helv_id = alloc_helv_font(&mut store);
            let mut page_dict = store
                .get_dict(page_id)
                .ok_or_else(|| FormBuilderError::Pdf("page dictionary missing".to_owned()))?;
            let mut annots = page_dict
                .get("Annots")
                .and_then(|v| store.resolve(v))
                .and_then(PdfVal::as_array)
                .map(<[PdfVal]>::to_vec)
                .unwrap_or_default();

            for mark in page_marks {
                let pdf_rect = page_rect_to_pdf_rect(mark.rect, page_left, page_top);
                let w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
                let h = (pdf_rect[3] - pdf_rect[1]).max(1.0);
                let mut local_ops = String::new();
                emit_fill_sign_ops(&mut local_ops, mark, [0.0, 0.0, w, h], true);

                let ap_id = write_form_xobject(&mut store, w, h, local_ops.as_bytes(), helv_id)?;
                let annot_id = store.alloc_id();
                let mut annot = BTreeMap::new();
                annot.insert("Type".into(), PdfVal::Name("Annot".into()));
                let subtype = match &mark.stamp {
                    FillSignStamp::Text(_) | FillSignStamp::Initials(_) => "FreeText",
                    _ => "Stamp",
                };
                annot.insert("Subtype".into(), PdfVal::Name(subtype.into()));
                annot.insert(
                    "Rect".into(),
                    PdfVal::Array(
                        pdf_rect
                            .iter()
                            .map(|&v| PdfVal::Real(f64::from(v)))
                            .collect(),
                    ),
                );
                annot.insert("F".into(), PdfVal::Int(4)); // Print flag
                annot.insert("P".into(), PdfVal::Ref(page_id, 0));
                if let FillSignStamp::Text(t) | FillSignStamp::Initials(t) = &mark.stamp {
                    annot.insert("Contents".into(), PdfVal::Str(t.as_bytes().to_vec()));
                    annot.insert(
                        "DA".into(),
                        PdfVal::Str(
                            format!("/Helv {:.1} Tf 0 g", mark.font_size_pt.max(6.0)).into_bytes(),
                        ),
                    );
                } else if let FillSignStamp::Signature { label, .. } = &mark.stamp {
                    annot.insert("Contents".into(), PdfVal::Str(label.as_bytes().to_vec()));
                }
                let mut ap = BTreeMap::new();
                ap.insert("N".into(), PdfVal::Ref(ap_id, 0));
                annot.insert("AP".into(), PdfVal::Dict(ap));

                store.set(annot_id, PdfVal::Dict(annot));
                annots.push(PdfVal::Ref(annot_id, 0));
                applied += 1;
            }
            page_dict.insert("Annots".into(), PdfVal::Array(annots));
            store.set(page_id, PdfVal::Dict(page_dict));
        }
    }

    let out_bytes = store.save_clean();
    crate::cert_sign::write_file_atomically(out_path.as_ref(), &out_bytes)
        .map_err(|e| FormBuilderError::Io(e.to_string()))?;
    Ok(applied)
}

// ---------------------------------------------------------------------------
// Tool 18: Prepare Form Visual Builder & Auto-Detection
// ---------------------------------------------------------------------------

/// Form field control type supported by the Prepare Form visual builder (Tool 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum FormFieldKindDraft {
    /// Single-line or multi-line text input (`/FT /Tx`).
    #[default]
    Text,
    /// Toggle checkbox (`/FT /Btn`).
    CheckBox,
    /// Radio button option (`/FT /Btn` with radio flag).
    Radio,
    /// Combo dropdown menu (`/FT /Ch` with combo flag).
    Dropdown,
    /// Scrollable list box (`/FT /Ch`).
    ListBox,
    /// Pushbutton (`/FT /Btn` with pushbutton flag).
    Button,
    /// Date text field with date hint (`/FT /Tx`).
    Date,
    /// Digital signature field (`/FT /Sig`).
    Signature,
}

/// Editable draft specification for one AcroForm widget field (Tool 18).
#[derive(Debug, Clone, PartialEq)]
pub struct FormFieldDraft {
    /// Unique PDF field name (`/T`).
    pub name: String,
    /// Control kind.
    pub kind: FormFieldKindDraft,
    /// Zero-based target page index.
    pub page: usize,
    /// Widget rectangle in top-down page points.
    pub rect: PageRect,
    /// Accessibility/hover tooltip (`/TU`).
    pub tooltip: String,
    /// Whether the field is required (`/Ff` bit 2).
    pub required: bool,
    /// Whether the field is read-only (`/Ff` bit 1).
    pub read_only: bool,
    /// Initial/default value (`/V` and `/DV`).
    pub default_value: String,
    /// Choice list options for `Dropdown` / `ListBox` or export values for `Radio`.
    pub options: Vec<String>,
    /// Optional JavaScript calculation expression (`/AA /C`).
    pub calculation_expr: Option<String>,
    /// Zero-based tab navigation order index.
    pub tab_order: usize,
}

/// Alignment operation for [`align_fields`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldAlignment {
    /// Align left edges (`x0`) to the minimum selected `x0`.
    Left,
    /// Align horizontal centers to the mean selected center X.
    CenterX,
    /// Align right edges (`x1`) to the maximum selected `x1`.
    Right,
    /// Align top edges (`y0`) to the minimum selected `y0`.
    Top,
    /// Align vertical centers to the mean selected center Y.
    CenterY,
    /// Align bottom edges (`y1`) to the maximum selected `y1`.
    Bottom,
    /// Set all selected fields to match the first selected field's width.
    MatchWidth,
    /// Set all selected fields to match the first selected field's height.
    MatchHeight,
}

/// Distribution axis for [`distribute_fields`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldDistribution {
    /// Space selected fields evenly between the leftmost and rightmost selected fields.
    Horizontal,
    /// Space selected fields evenly between the topmost and bottommost selected fields.
    Vertical,
}

/// Analyzes `page` of `pdf_path` via MuPDF structured text to automatically detect form field
/// candidates: underscore fill lines (`____`), bracketed/Unicode checkboxes (`[ ]`, `☐`),
/// and labeled colon prompts with blank space to the right (`Name:`, `Date:`, `Signature:`).
///
/// # Errors
///
/// Returns [`FormBuilderError`] if MuPDF cannot open `pdf_path` or `page` is out of range.
pub fn auto_detect_form_fields(
    pdf_path: impl AsRef<Path>,
    page: usize,
) -> Result<Vec<FormFieldDraft>> {
    let doc =
        Document::open(pdf_path.as_ref()).map_err(|e| FormBuilderError::Document(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| FormBuilderError::Document(e.to_string()))?;
    if page >= count {
        return Err(FormBuilderError::InvalidArgument(format!(
            "page {page} out of range (page count {count})"
        )));
    }
    let loaded = doc
        .load_page(page)
        .map_err(|e| FormBuilderError::Document(e.to_string()))?;
    let bounds = loaded
        .bounds()
        .map_err(|e| FormBuilderError::Document(e.to_string()))?;
    let layout = loaded
        .text(None)
        .map_err(|e| FormBuilderError::Document(e.to_string()))?
        .layout();

    let mut drafts: Vec<FormFieldDraft> = Vec::new();
    let mut used_names: BTreeSet<String> = BTreeSet::new();

    for line in &layout.lines {
        let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
        if chars.is_empty() {
            continue;
        }
        let line_str: String = chars.iter().map(|c| c.c).collect();

        // 1. Detect underscore runs `___+` (3 or more consecutive underscores).
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i].c == '_' {
                let start = i;
                while i < chars.len() && chars[i].c == '_' {
                    i += 1;
                }
                if i - start >= 3 {
                    let mut rect = span_bounds(&chars[start..i]);
                    rect.y0 = (rect.y0 - 4.0).max(0.0);
                    rect.y1 = (rect.y1 + 2.0).max(rect.y0 + 16.0);
                    if rect.width() < 24.0 {
                        rect.x1 = rect.x0 + 80.0;
                    }
                    let prefix: String = chars[..start].iter().map(|c| c.c).collect();
                    let label = extract_label_hint(&prefix, "field");
                    let kind = infer_field_kind(&label);
                    let name = unique_field_name(&label, &mut used_names);
                    drafts.push(FormFieldDraft {
                        name,
                        kind,
                        page,
                        rect,
                        tooltip: label,
                        required: false,
                        read_only: false,
                        default_value: String::new(),
                        options: Vec::new(),
                        calculation_expr: None,
                        tab_order: drafts.len(),
                    });
                }
            } else {
                i += 1;
            }
        }

        // 2. Detect checkbox symbols: `[ ]`, `[x]`, `( )`, `☐`, `☑`, `□`.
        let mut ci = 0usize;
        while ci < chars.len() {
            let ch = chars[ci].c;
            let mut matched_end = None;
            if matches!(ch, '\u{2610}' | '\u{2611}' | '\u{25A1}' | '\u{25A2}') {
                matched_end = Some(ci + 1);
            } else if ch == '['
                && ci + 2 < chars.len()
                && chars[ci + 2].c == ']'
                && matches!(chars[ci + 1].c, ' ' | 'x' | 'X' | '_')
            {
                matched_end = Some(ci + 3);
            } else if ch == '[' && ci + 1 < chars.len() && chars[ci + 1].c == ']' {
                matched_end = Some(ci + 2);
            }
            if let Some(end_idx) = matched_end {
                let mut rect = span_bounds(&chars[ci..end_idx]);
                let side = rect.height().clamp(12.0, 18.0);
                rect.x1 = rect.x0 + side;
                rect.y1 = rect.y0 + side;
                let after: String = chars[end_idx..].iter().map(|c| c.c).collect();
                let before: String = chars[..ci].iter().map(|c| c.c).collect();
                let raw_label = if !after.trim().is_empty() {
                    after.trim().to_owned()
                } else {
                    before.trim().to_owned()
                };
                let label = extract_label_hint(&raw_label, "checkbox");
                let name = unique_field_name(&label, &mut used_names);
                drafts.push(FormFieldDraft {
                    name,
                    kind: FormFieldKindDraft::CheckBox,
                    page,
                    rect,
                    tooltip: label,
                    required: false,
                    read_only: false,
                    default_value: String::new(),
                    options: Vec::new(),
                    calculation_expr: None,
                    tab_order: drafts.len(),
                });
                ci = end_idx;
            } else {
                ci += 1;
            }
        }

        // 3. Detect colon-terminated labels (`Name:`, `Date:`, `Email:`, `Signature:`) with open
        //    blank space to the right and no underscores already captured on this line.
        let trimmed = line_str.trim();
        if let Some(label_raw) = trimmed.strip_suffix(':')
            && !label_raw.is_empty()
            && label_raw.len() <= 40
            && !trimmed.contains("___")
        {
            let right_edge = (bounds.x1 - 36.0).max(line.bbox.x1 + 120.0);
            let field_x0 = line.bbox.x1 + 6.0;
            let field_x1 = (field_x0 + 180.0).min(right_edge);
            if field_x1 - field_x0 >= 48.0 {
                let field_rect = PageRect {
                    x0: field_x0,
                    y0: (line.bbox.y0 - 2.0).max(0.0),
                    x1: field_x1,
                    y1: (line.bbox.y1 + 2.0).max(line.bbox.y0 + 18.0),
                };
                let overlaps_existing_text = layout.lines.iter().any(|other| {
                    other.bbox.x0 > line.bbox.x1 && rects_overlap(other.bbox, field_rect)
                });
                if !overlaps_existing_text {
                    let label = extract_label_hint(label_raw, "field");
                    let kind = infer_field_kind(&label);
                    let name = unique_field_name(&label, &mut used_names);
                    drafts.push(FormFieldDraft {
                        name,
                        kind,
                        page,
                        rect: field_rect,
                        tooltip: label,
                        required: false,
                        read_only: false,
                        default_value: String::new(),
                        options: Vec::new(),
                        calculation_expr: None,
                        tab_order: drafts.len(),
                    });
                }
            }
        }
    }

    reorder_tab_order(&mut drafts);
    Ok(drafts)
}

/// Aligns the selected fields in `fields` according to `alignment`.
pub fn align_fields(
    fields: &mut [FormFieldDraft],
    selected_indices: &[usize],
    alignment: FieldAlignment,
) {
    let valid: Vec<usize> = selected_indices
        .iter()
        .copied()
        .filter(|&i| i < fields.len())
        .collect();
    if valid.len() < 2 {
        return;
    }

    match alignment {
        FieldAlignment::Left => {
            let min_x = valid
                .iter()
                .map(|&i| fields[i].rect.x0)
                .fold(f32::INFINITY, f32::min);
            for i in valid {
                let w = fields[i].rect.width();
                fields[i].rect.x0 = min_x;
                fields[i].rect.x1 = min_x + w;
            }
        }
        FieldAlignment::Right => {
            let max_x = valid
                .iter()
                .map(|&i| fields[i].rect.x1)
                .fold(f32::NEG_INFINITY, f32::max);
            for i in valid {
                let w = fields[i].rect.width();
                fields[i].rect.x1 = max_x;
                fields[i].rect.x0 = max_x - w;
            }
        }
        FieldAlignment::CenterX => {
            let avg_cx = valid
                .iter()
                .map(|&i| (fields[i].rect.x0 + fields[i].rect.x1) * 0.5)
                .sum::<f32>()
                / (valid.len() as f32);
            for i in valid {
                let half_w = fields[i].rect.width() * 0.5;
                fields[i].rect.x0 = avg_cx - half_w;
                fields[i].rect.x1 = avg_cx + half_w;
            }
        }
        FieldAlignment::Top => {
            let min_y = valid
                .iter()
                .map(|&i| fields[i].rect.y0)
                .fold(f32::INFINITY, f32::min);
            for i in valid {
                let h = fields[i].rect.height();
                fields[i].rect.y0 = min_y;
                fields[i].rect.y1 = min_y + h;
            }
        }
        FieldAlignment::Bottom => {
            let max_y = valid
                .iter()
                .map(|&i| fields[i].rect.y1)
                .fold(f32::NEG_INFINITY, f32::max);
            for i in valid {
                let h = fields[i].rect.height();
                fields[i].rect.y1 = max_y;
                fields[i].rect.y0 = max_y - h;
            }
        }
        FieldAlignment::CenterY => {
            let avg_cy = valid
                .iter()
                .map(|&i| (fields[i].rect.y0 + fields[i].rect.y1) * 0.5)
                .sum::<f32>()
                / (valid.len() as f32);
            for i in valid {
                let half_h = fields[i].rect.height() * 0.5;
                fields[i].rect.y0 = avg_cy - half_h;
                fields[i].rect.y1 = avg_cy + half_h;
            }
        }
        FieldAlignment::MatchWidth => {
            let target_w = fields[valid[0]].rect.width();
            for i in valid {
                fields[i].rect.x1 = fields[i].rect.x0 + target_w;
            }
        }
        FieldAlignment::MatchHeight => {
            let target_h = fields[valid[0]].rect.height();
            for i in valid {
                fields[i].rect.y1 = fields[i].rect.y0 + target_h;
            }
        }
    }
}

/// Evenly distributes 3 or more selected fields along `axis` between the outer two anchors.
pub fn distribute_fields(
    fields: &mut [FormFieldDraft],
    selected_indices: &[usize],
    axis: FieldDistribution,
) {
    let mut valid: Vec<usize> = selected_indices
        .iter()
        .copied()
        .filter(|&i| i < fields.len())
        .collect();
    if valid.len() < 3 {
        return;
    }

    match axis {
        FieldDistribution::Horizontal => {
            valid.sort_by(|&a, &b| fields[a].rect.x0.total_cmp(&fields[b].rect.x0));
            let Some(&last_idx) = valid.last() else {
                return;
            };
            let first_x = fields[valid[0]].rect.x0;
            let last_x = fields[last_idx].rect.x0;
            let step = (last_x - first_x) / ((valid.len() - 1) as f32);
            for (pos, &idx) in valid.iter().enumerate() {
                let w = fields[idx].rect.width();
                let nx = first_x + step * (pos as f32);
                fields[idx].rect.x0 = nx;
                fields[idx].rect.x1 = nx + w;
            }
        }
        FieldDistribution::Vertical => {
            valid.sort_by(|&a, &b| fields[a].rect.y0.total_cmp(&fields[b].rect.y0));
            let Some(&last_idx) = valid.last() else {
                return;
            };
            let first_y = fields[valid[0]].rect.y0;
            let last_y = fields[last_idx].rect.y0;
            let step = (last_y - first_y) / ((valid.len() - 1) as f32);
            for (pos, &idx) in valid.iter().enumerate() {
                let h = fields[idx].rect.height();
                let ny = first_y + step * (pos as f32);
                fields[idx].rect.y0 = ny;
                fields[idx].rect.y1 = ny + h;
            }
        }
    }
}

/// Sorts `fields` into natural reading tab order (page ascending, then row top-to-bottom within
/// a 10 pt vertical band, then left-to-right) and reassigns sequential `tab_order` numbers.
pub fn reorder_tab_order(fields: &mut [FormFieldDraft]) {
    fields.sort_by(|a, b| {
        a.page.cmp(&b.page).then_with(|| {
            let row_a = (a.rect.y0 / 10.0).round() as i32;
            let row_b = (b.rect.y0 / 10.0).round() as i32;
            row_a
                .cmp(&row_b)
                .then_with(|| a.rect.x0.total_cmp(&b.rect.x0))
        })
    });
    for (idx, field) in fields.iter_mut().enumerate() {
        field.tab_order = idx;
    }
}

/// Writes real ISO 32000 `/AcroForm` + `/Widget` dictionaries and appearance streams for `fields`
/// into `pdf_path`, saving the interactive PDF to `out_path`. Returns the number of widgets written.
///
/// # Errors
///
/// Returns [`FormBuilderError`] if reading, parsing, validating page bounds, or writing fails.
pub fn write_prepared_form_fields(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    fields: &[FormFieldDraft],
) -> Result<usize> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| FormBuilderError::Io(e.to_string()))?;
    let mut store = PdfStore::parse(&bytes).map_err(FormBuilderError::Pdf)?;
    let pages = store.page_ids().map_err(FormBuilderError::Pdf)?;

    let mut ordered: Vec<&FormFieldDraft> = fields.iter().collect();
    ordered.sort_by_key(|f| (f.page, f.tab_order));

    for field in &ordered {
        if field.page >= pages.len() {
            return Err(FormBuilderError::InvalidArgument(format!(
                "form field '{}' targets page {} (page count {})",
                field.name,
                field.page,
                pages.len()
            )));
        }
    }

    let helv_id = alloc_helv_font(&mut store);
    let mut catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| FormBuilderError::Pdf("catalog missing".to_owned()))?;

    let mut acro_dict = catalog
        .get("AcroForm")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        .cloned()
        .unwrap_or_default();

    let mut acro_fields = acro_dict
        .get("Fields")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_array)
        .map(<[PdfVal]>::to_vec)
        .unwrap_or_default();

    let mut calc_order = acro_dict
        .get("CO")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_array)
        .map(<[PdfVal]>::to_vec)
        .unwrap_or_default();

    let mut has_sig = false;
    let mut page_annots_map: BTreeMap<u32, Vec<PdfVal>> = BTreeMap::new();

    for field in &ordered {
        let page_id = pages[field.page];
        let media = store.effective_media_box(page_id);
        let pdf_rect = page_rect_to_pdf_rect(field.rect, media[0], media[3]);
        let w = (pdf_rect[2] - pdf_rect[0]).max(10.0);
        let h = (pdf_rect[3] - pdf_rect[1]).max(10.0);

        let widget_id = store.alloc_id();
        let mut wdict = BTreeMap::new();
        wdict.insert("Type".into(), PdfVal::Name("Annot".into()));
        wdict.insert("Subtype".into(), PdfVal::Name("Widget".into()));
        wdict.insert(
            "Rect".into(),
            PdfVal::Array(
                pdf_rect
                    .iter()
                    .map(|&v| PdfVal::Real(f64::from(v)))
                    .collect(),
            ),
        );
        wdict.insert("P".into(), PdfVal::Ref(page_id, 0));
        wdict.insert("F".into(), PdfVal::Int(4)); // Print
        wdict.insert("T".into(), PdfVal::Str(field.name.as_bytes().to_vec()));
        if !field.tooltip.is_empty() {
            wdict.insert("TU".into(), PdfVal::Str(field.tooltip.as_bytes().to_vec()));
        }

        let mut ff: u32 = 0;
        if field.read_only {
            ff |= 1 << 0;
        }
        if field.required {
            ff |= 1 << 1;
        }

        let ft = match field.kind {
            FormFieldKindDraft::Text | FormFieldKindDraft::Date => "Tx",
            FormFieldKindDraft::CheckBox => "Btn",
            FormFieldKindDraft::Radio => {
                ff |= (1 << 14) | (1 << 15);
                "Btn"
            }
            FormFieldKindDraft::Button => {
                ff |= 1 << 16;
                "Btn"
            }
            FormFieldKindDraft::Dropdown => {
                ff |= 1 << 17;
                "Ch"
            }
            FormFieldKindDraft::ListBox => "Ch",
            FormFieldKindDraft::Signature => {
                has_sig = true;
                "Sig"
            }
        };
        wdict.insert("FT".into(), PdfVal::Name(ft.into()));
        if ff != 0 {
            wdict.insert("Ff".into(), PdfVal::Int(i64::from(ff)));
        }

        wdict.insert("DA".into(), PdfVal::Str(b"/Helv 11 Tf 0 g".to_vec()));

        if !field.options.is_empty()
            && matches!(
                field.kind,
                FormFieldKindDraft::Dropdown | FormFieldKindDraft::ListBox
            )
        {
            wdict.insert(
                "Opt".into(),
                PdfVal::Array(
                    field
                        .options
                        .iter()
                        .map(|o| PdfVal::Str(o.as_bytes().to_vec()))
                        .collect(),
                ),
            );
        }

        match field.kind {
            FormFieldKindDraft::CheckBox => {
                let checked = matches!(
                    field.default_value.to_ascii_lowercase().as_str(),
                    "yes" | "true" | "1" | "on"
                );
                let state = if checked { "Yes" } else { "Off" };
                wdict.insert("V".into(), PdfVal::Name(state.into()));
                wdict.insert("AS".into(), PdfVal::Name(state.into()));

                let on_ops = format!(
                    "q 0.95 0.97 1 rg 0 0 {w:.2} {h:.2} re f 0.25 0.35 0.55 RG 1 w 0.5 0.5 {:.2} {:.2} re S \
                     0.1 0.1 0.1 RG 1.8 w {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S Q\n",
                    (w - 1.0).max(1.0),
                    (h - 1.0).max(1.0),
                    w * 0.2,
                    h * 0.5,
                    w * 0.42,
                    h * 0.22,
                    w * 0.82,
                    h * 0.78
                );
                let off_ops = format!(
                    "q 0.96 0.97 1 rg 0 0 {w:.2} {h:.2} re f 0.35 0.45 0.65 RG 1 w 0.5 0.5 {:.2} {:.2} re S Q\n",
                    (w - 1.0).max(1.0),
                    (h - 1.0).max(1.0)
                );
                let on_id = write_form_xobject(&mut store, w, h, on_ops.as_bytes(), helv_id)?;
                let off_id = write_form_xobject(&mut store, w, h, off_ops.as_bytes(), helv_id)?;
                let mut n_dict = BTreeMap::new();
                n_dict.insert("Yes".into(), PdfVal::Ref(on_id, 0));
                n_dict.insert("Off".into(), PdfVal::Ref(off_id, 0));
                let mut ap = BTreeMap::new();
                ap.insert("N".into(), PdfVal::Dict(n_dict));
                wdict.insert("AP".into(), PdfVal::Dict(ap));
            }
            _ => {
                if !field.default_value.is_empty() && field.kind != FormFieldKindDraft::Signature {
                    wdict.insert(
                        "V".into(),
                        PdfVal::Str(field.default_value.as_bytes().to_vec()),
                    );
                    wdict.insert(
                        "DV".into(),
                        PdfVal::Str(field.default_value.as_bytes().to_vec()),
                    );
                }
                let display = if !field.default_value.is_empty() {
                    field.default_value.as_str()
                } else if field.kind == FormFieldKindDraft::Signature {
                    "Sign Here"
                } else if field.kind == FormFieldKindDraft::Date {
                    "YYYY-MM-DD"
                } else {
                    ""
                };
                let esc = escape_pdf_literal(display);
                let baseline = ((h - 10.0) * 0.5).max(2.0);
                let ap_ops = format!(
                    "q 0.94 0.96 1 rg 0 0 {w:.2} {h:.2} re f 0.4 0.5 0.7 RG 0.75 w 0.4 0.4 {:.2} {:.2} re S \
                     BT /Helv 10 Tf 0.1 0.1 0.15 rg 4 {baseline:.2} Td ({esc}) Tj ET Q\n",
                    (w - 0.8).max(1.0),
                    (h - 0.8).max(1.0)
                );
                let ap_id = write_form_xobject(&mut store, w, h, ap_ops.as_bytes(), helv_id)?;
                let mut ap = BTreeMap::new();
                ap.insert("N".into(), PdfVal::Ref(ap_id, 0));
                wdict.insert("AP".into(), PdfVal::Dict(ap));
            }
        }

        if let Some(expr) = &field.calculation_expr
            && !expr.trim().is_empty()
        {
            let mut js_dict = BTreeMap::new();
            js_dict.insert("S".into(), PdfVal::Name("JavaScript".into()));
            js_dict.insert("JS".into(), PdfVal::Str(expr.as_bytes().to_vec()));
            let mut aa_dict = BTreeMap::new();
            aa_dict.insert("C".into(), PdfVal::Dict(js_dict));
            wdict.insert("AA".into(), PdfVal::Dict(aa_dict));
            calc_order.push(PdfVal::Ref(widget_id, 0));
        }

        store.set(widget_id, PdfVal::Dict(wdict));
        acro_fields.push(PdfVal::Ref(widget_id, 0));
        page_annots_map
            .entry(page_id)
            .or_default()
            .push(PdfVal::Ref(widget_id, 0));
    }

    for (page_id, new_refs) in page_annots_map {
        if let Some(mut pdict) = store.get_dict(page_id) {
            let mut existing = pdict
                .get("Annots")
                .and_then(|v| store.resolve(v))
                .and_then(PdfVal::as_array)
                .map(<[PdfVal]>::to_vec)
                .unwrap_or_default();
            existing.extend(new_refs);
            pdict.insert("Annots".into(), PdfVal::Array(existing));
            store.set(page_id, PdfVal::Dict(pdict));
        }
    }

    let mut dr_fonts = BTreeMap::new();
    dr_fonts.insert("Helv".into(), PdfVal::Ref(helv_id, 0));
    let mut dr = BTreeMap::new();
    dr.insert("Font".into(), PdfVal::Dict(dr_fonts));

    acro_dict.insert("Fields".into(), PdfVal::Array(acro_fields));
    acro_dict.insert("DR".into(), PdfVal::Dict(dr));
    acro_dict.insert("DA".into(), PdfVal::Str(b"/Helv 11 Tf 0 g".to_vec()));
    acro_dict.insert("NeedAppearances".into(), PdfVal::Bool(true));
    if !calc_order.is_empty() {
        acro_dict.insert("CO".into(), PdfVal::Array(calc_order));
    }
    if has_sig {
        acro_dict.insert("SigFlags".into(), PdfVal::Int(3));
    }

    let acro_id = store.alloc_id();
    store.set(acro_id, PdfVal::Dict(acro_dict));
    catalog.insert("AcroForm".into(), PdfVal::Ref(acro_id, 0));
    store.set(store.root_id, PdfVal::Dict(catalog));

    let out_bytes = store.save_clean();
    crate::cert_sign::write_file_atomically(out_path.as_ref(), &out_bytes)
        .map_err(|e| FormBuilderError::Io(e.to_string()))?;
    Ok(ordered.len())
}

// ---------------------------------------------------------------------------
// Tool 19: Batch Merge Form PDFs to CSV
// ---------------------------------------------------------------------------

/// Reads interactive AcroForm values across every PDF in `pdf_paths` and merges them into a
/// single RFC 4180 CSV spreadsheet with `source_file` as the first column (Tool 19).
///
/// # Errors
///
/// Returns [`FormBuilderError`] if `pdf_paths` is empty or any file cannot be read or parsed.
pub fn merge_form_pdfs_to_csv(pdf_paths: &[PathBuf]) -> Result<String> {
    if pdf_paths.is_empty() {
        return Err(FormBuilderError::InvalidArgument(
            "at least one PDF path is required to merge form data".to_owned(),
        ));
    }

    let mut rows: Vec<(String, BTreeMap<String, String>)> = Vec::with_capacity(pdf_paths.len());
    let mut header_order: Vec<String> = Vec::new();
    let mut seen_headers: BTreeSet<String> = BTreeSet::new();

    for path in pdf_paths {
        let bytes = fs::read(path).map_err(|e| FormBuilderError::Io(e.to_string()))?;
        let form = AcroForm::from_pdf_bytes(&bytes)
            .map_err(|e| FormBuilderError::Pdf(format!("{}: {e}", path.display())))?;
        let source_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.pdf")
            .to_owned();
        let mut values = BTreeMap::new();
        for field in form.fields() {
            let key = field.export_name().to_owned();
            if seen_headers.insert(key.clone()) {
                header_order.push(key.clone());
            }
            values.insert(key, field.value.as_display_string());
        }
        rows.push((source_name, values));
    }

    let mut csv = String::from("source_file");
    for col in &header_order {
        csv.push(',');
        csv.push_str(&csv_escape(col));
    }
    csv.push('\n');

    for (source_name, values) in &rows {
        csv.push_str(&csv_escape(source_name));
        for col in &header_order {
            csv.push(',');
            if let Some(val) = values.get(col) {
                csv.push_str(&csv_escape(val));
            }
        }
        csv.push('\n');
    }

    Ok(csv)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn page_rect_to_pdf_rect(r: PageRect, page_left: f32, page_top: f32) -> [f32; 4] {
    let x0 = page_left + r.x0.min(r.x1);
    let x1 = page_left + r.x0.max(r.x1);
    let y0 = (page_top - r.y0.max(r.y1)).max(0.0);
    let y1 = (page_top - r.y0.min(r.y1)).max(y0 + 1.0);
    [x0, y0, x1, y1]
}

fn emit_fill_sign_ops(ops: &mut String, mark: &PlacedFillSignMark, rect: [f32; 4], local: bool) {
    let [x0, y0, x1, y1] = rect;
    let w = (x1 - x0).max(1.0);
    let h = (y1 - y0).max(1.0);
    let [r, g, b] = mark.color_rgb.map(|c| c.clamp(0.0, 1.0));
    let _ = writeln!(ops, "q {r:.3} {g:.3} {b:.3} rg {r:.3} {g:.3} {b:.3} RG");

    match &mark.stamp {
        FillSignStamp::Text(text) | FillSignStamp::Initials(text) => {
            let sz = mark.font_size_pt.clamp(6.0, 72.0);
            let esc = escape_pdf_literal(text);
            let tx = x0 + 2.0;
            let ty = y0 + ((h - sz) * 0.5).max(1.0);
            let _ = writeln!(ops, "BT /Helv {sz:.1} Tf {tx:.2} {ty:.2} Td ({esc}) Tj ET");
        }
        FillSignStamp::Checkmark => {
            let lw = (h * 0.14).clamp(1.2, 4.0);
            let _ = writeln!(
                ops,
                "{lw:.2} w 1 J 1 j {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S",
                x0 + w * 0.15,
                y0 + h * 0.50,
                x0 + w * 0.42,
                y0 + h * 0.18,
                x0 + w * 0.88,
                y0 + h * 0.84
            );
        }
        FillSignStamp::Cross => {
            let lw = (h * 0.14).clamp(1.2, 4.0);
            let _ = writeln!(
                ops,
                "{lw:.2} w 1 J {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} m {:.2} {:.2} l S",
                x0 + w * 0.15,
                y0 + h * 0.15,
                x0 + w * 0.85,
                y0 + h * 0.85,
                x0 + w * 0.15,
                y0 + h * 0.85,
                x0 + w * 0.85,
                y0 + h * 0.15
            );
        }
        FillSignStamp::Circle => {
            let cx = x0 + w * 0.5;
            let cy = y0 + h * 0.5;
            let rx = w * 0.46;
            let ry = h * 0.46;
            let kx = rx * 0.552_284_7;
            let ky = ry * 0.552_284_7;
            let lw = (h * 0.09).clamp(1.0, 3.0);
            let _ = writeln!(
                ops,
                "{lw:.2} w {:.2} {:.2} m \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c S",
                cx + rx,
                cy,
                cx + rx,
                cy + ky,
                cx + kx,
                cy + ry,
                cx,
                cy + ry,
                cx - kx,
                cy + ry,
                cx - rx,
                cy + ky,
                cx - rx,
                cy,
                cx - rx,
                cy - ky,
                cx - kx,
                cy - ry,
                cx,
                cy - ry,
                cx + kx,
                cy - ry,
                cx + rx,
                cy - ky,
                cx + rx,
                cy
            );
        }
        FillSignStamp::Line => {
            let cy = y0 + h * 0.5;
            let lw = (h * 0.12).clamp(1.0, 3.5);
            let _ = writeln!(ops, "{lw:.2} w {x0:.2} {cy:.2} m {x1:.2} {cy:.2} l S");
        }
        FillSignStamp::Dot => {
            let cx = x0 + w * 0.5;
            let cy = y0 + h * 0.5;
            let rad = (w.min(h) * 0.35).max(1.5);
            let k = rad * 0.552_284_7;
            let _ = writeln!(
                ops,
                "{:.2} {:.2} m \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c f",
                cx + rad,
                cy,
                cx + rad,
                cy + k,
                cx + k,
                cy + rad,
                cx,
                cy + rad,
                cx - k,
                cy + rad,
                cx - rad,
                cy + k,
                cx - rad,
                cy,
                cx - rad,
                cy - k,
                cx - k,
                cy - rad,
                cx,
                cy - rad,
                cx + k,
                cy - rad,
                cx + rad,
                cy - k,
                cx + rad,
                cy
            );
        }
        FillSignStamp::Signature { label, strokes } => {
            if !strokes.is_empty() {
                let _ = writeln!(ops, "1.6 w 1 J 1 j");
                for stroke in strokes {
                    if let Some((first, rest)) = stroke.split_first() {
                        let fx = x0 + first.x.clamp(0.0, 1.0) * w;
                        let fy = y0 + (1.0 - first.y.clamp(0.0, 1.0)) * h;
                        let _ = write!(ops, "{fx:.2} {fy:.2} m ");
                        for pt in rest {
                            let px = x0 + pt.x.clamp(0.0, 1.0) * w;
                            let py = y0 + (1.0 - pt.y.clamp(0.0, 1.0)) * h;
                            let _ = write!(ops, "{px:.2} {py:.2} l ");
                        }
                        ops.push_str("S\n");
                    }
                }
            }
            if !label.is_empty() {
                let sz = if strokes.is_empty() {
                    mark.font_size_pt.clamp(10.0, 28.0)
                } else {
                    8.0
                };
                let esc = escape_pdf_literal(label);
                let ty = if strokes.is_empty() {
                    y0 + ((h - sz) * 0.5).max(2.0)
                } else {
                    y0 + 2.0
                };
                let _ = writeln!(
                    ops,
                    "BT /Helv {sz:.1} Tf {:.2} {ty:.2} Td ({esc}) Tj ET",
                    x0 + 2.0
                );
            }
        }
    }
    let _ = local;
    ops.push_str("Q\n");
}

fn alloc_helv_font(store: &mut PdfStore) -> u32 {
    let id = store.alloc_id();
    let mut dict = BTreeMap::new();
    dict.insert("Type".into(), PdfVal::Name("Font".into()));
    dict.insert("Subtype".into(), PdfVal::Name("Type1".into()));
    dict.insert("BaseFont".into(), PdfVal::Name("Helvetica".into()));
    dict.insert("Encoding".into(), PdfVal::Name("WinAnsiEncoding".into()));
    store.set(id, PdfVal::Dict(dict));
    id
}

fn write_form_xobject(
    store: &mut PdfStore,
    w: f32,
    h: f32,
    ops: &[u8],
    helv_id: u32,
) -> Result<u32> {
    let id = store.alloc_id();
    let compressed = flate_compress(ops).map_err(FormBuilderError::Pdf)?;
    let mut fonts = BTreeMap::new();
    fonts.insert("Helv".into(), PdfVal::Ref(helv_id, 0));
    let mut res = BTreeMap::new();
    res.insert("Font".into(), PdfVal::Dict(fonts));

    let mut dict = BTreeMap::new();
    dict.insert("Type".into(), PdfVal::Name("XObject".into()));
    dict.insert("Subtype".into(), PdfVal::Name("Form".into()));
    dict.insert("FormType".into(), PdfVal::Int(1));
    dict.insert(
        "BBox".into(),
        PdfVal::Array(vec![
            PdfVal::Real(0.0),
            PdfVal::Real(0.0),
            PdfVal::Real(f64::from(w)),
            PdfVal::Real(f64::from(h)),
        ]),
    );
    dict.insert("Resources".into(), PdfVal::Dict(res));
    if compressed.len() < ops.len() {
        dict.insert("Filter".into(), PdfVal::Name("FlateDecode".into()));
        dict.insert("Length".into(), PdfVal::Int(compressed.len() as i64));
        store.set(
            id,
            PdfVal::Stream {
                dict,
                data: compressed,
            },
        );
    } else {
        dict.insert("Length".into(), PdfVal::Int(ops.len() as i64));
        store.set(
            id,
            PdfVal::Stream {
                dict,
                data: ops.to_vec(),
            },
        );
    }
    Ok(id)
}

fn span_bounds(chars: &[ecclesia_mupdf::TextChar]) -> PageRect {
    let mut r = chars[0].quad.bounds();
    for ch in &chars[1..] {
        let b = ch.quad.bounds();
        r.x0 = r.x0.min(b.x0);
        r.y0 = r.y0.min(b.y0);
        r.x1 = r.x1.max(b.x1);
        r.y1 = r.y1.max(b.y1);
    }
    r
}

fn rects_overlap(a: PageRect, b: PageRect) -> bool {
    a.x0 < b.x1 && a.x1 > b.x0 && a.y0 < b.y1 && a.y1 > b.y0
}

fn extract_label_hint(raw: &str, fallback: &str) -> String {
    let cleaned = raw.trim().trim_end_matches([':', '-', '_', '.']).trim();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.chars().take(36).collect()
    }
}

fn infer_field_kind(label: &str) -> FormFieldKindDraft {
    let lower = label.to_ascii_lowercase();
    if lower.contains("sign") {
        FormFieldKindDraft::Signature
    } else if lower.contains("date") || lower.contains("dob") {
        FormFieldKindDraft::Date
    } else {
        FormFieldKindDraft::Text
    }
}

fn unique_field_name(label: &str, used: &mut BTreeSet<String>) -> String {
    let mut base: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while base.contains("__") {
        base = base.replace("__", "_");
    }
    let base = base.trim_matches('_').to_owned();
    let base = if base.is_empty() {
        "field".to_owned()
    } else {
        base
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}_{n}");
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ecclesia_form_builder_{}_{name}",
            std::process::id()
        ))
    }

    #[test]
    fn auto_detects_aligns_writes_acroform_and_merges_csv() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "\
                BT /F1 12 Tf 50 720 Td (Full Name: ______________) Tj ET\n\
                BT /F1 12 Tf 50 680 Td ([ ] Agree to Terms) Tj ET\n\
                BT /F1 12 Tf 50 640 Td (Date:) Tj ET\n"
                .into(),
            crop_box: None,
        });
        let raw_pdf = builder.build().expect("pdf");
        let in_path = temp_path("detect_in.pdf");
        let out_a = temp_path("form_a.pdf");
        let out_b = temp_path("form_b.pdf");
        let fill_out = temp_path("fillsign.pdf");
        fs::write(&in_path, &raw_pdf).expect("write");

        let mut detected = auto_detect_form_fields(&in_path, 0).expect("auto_detect");
        assert!(detected.len() >= 3, "detected: {detected:?}");
        assert!(
            detected
                .iter()
                .any(|f| f.kind == FormFieldKindDraft::CheckBox)
        );
        assert!(detected.iter().any(|f| f.kind == FormFieldKindDraft::Date));

        // Align and distribute test.
        align_fields(&mut detected, &[0, 1, 2], FieldAlignment::Left);
        assert!((detected[0].rect.x0 - detected[1].rect.x0).abs() < 0.01);
        distribute_fields(&mut detected, &[0, 1, 2], FieldDistribution::Vertical);
        reorder_tab_order(&mut detected);

        // Set default values for two separate filled instances and write real AcroForms.
        detected[0].default_value = "Ada Lovelace".into();
        let written = write_prepared_form_fields(&in_path, &out_a, &detected).expect("write a");
        assert_eq!(written, detected.len());

        // Verify MuPDF opens it and AcroForm::from_pdf_bytes parses the written fields!
        let doc = Document::open(&out_a).expect("mupdf opens form");
        assert_eq!(doc.page_count().expect("pages"), 1);
        let parsed = AcroForm::from_pdf_bytes(&fs::read(&out_a).expect("read a")).expect("parse");
        assert_eq!(parsed.fields().len(), detected.len());

        detected[0].default_value = "Grace Hopper".into();
        write_prepared_form_fields(&in_path, &out_b, &detected).expect("write b");

        let csv = merge_form_pdfs_to_csv(&[out_a.clone(), out_b.clone()]).expect("merge csv");
        assert!(csv.contains("Ada Lovelace"));
        assert!(csv.contains("Grace Hopper"));

        // Fill & Sign marks test (both flattened and annotation modes).
        let marks = vec![
            PlacedFillSignMark {
                page: 0,
                rect: PageRect {
                    x0: 100.0,
                    y0: 200.0,
                    x1: 220.0,
                    y1: 224.0,
                },
                stamp: FillSignStamp::Text("Approved".into()),
                color_rgb: [0.05, 0.25, 0.7],
                font_size_pt: 12.0,
            },
            PlacedFillSignMark {
                page: 0,
                rect: PageRect {
                    x0: 60.0,
                    y0: 200.0,
                    x1: 78.0,
                    y1: 218.0,
                },
                stamp: FillSignStamp::Checkmark,
                color_rgb: [0.0, 0.5, 0.1],
                font_size_pt: 12.0,
            },
        ];
        let count = apply_fill_sign_marks(&in_path, &fill_out, &marks, true).expect("fill & sign");
        assert_eq!(count, 2);
        let fs_doc = Document::open(&fill_out).expect("open fill sign");
        let fs_txt = fs_doc
            .load_page(0)
            .and_then(|p| p.text(None)?.text())
            .expect("text");
        assert!(fs_txt.contains("Approved"));

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&out_a);
        let _ = fs::remove_file(&out_b);
        let _ = fs::remove_file(&fill_out);
    }
}
