//! PDF/UA and WCAG 2.1 accessibility checker, autotagger, reading-order extractor,
//! alt-text manager, and HTML conformance reporter (Tool 30).
//!
//! Inspects PDF metadata, catalog `/Lang`, `/MarkInfo`, `/StructTreeRoot`, figure `/Alt`
//! coverage, bookmarks, screen-reader permissions, `/Tabs /S` order, and rendered text
//! luminance contrast, and can write clean ISO 32000 structure trees and remediation metadata.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::Path;

use ecclesia_core::crypto::{DocumentAction, inspect_encryption};
use ecclesia_mupdf::{Background, Document, Matrix, PageRect};

use crate::pdf_obj::{PdfStore, PdfVal};

/// Error returned by accessibility auditing or remediation operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum AccessibilityError {
    /// Failed to read or write a file.
    Io(String),
    /// MuPDF could not open, render, or inspect the PDF.
    Document(String),
    /// PDF object-graph parsing or update failed.
    Pdf(String),
    /// Requested page index is out of range.
    OutOfRange(String),
}

impl fmt::Display for AccessibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "accessibility I/O error: {msg}"),
            Self::Document(msg) => write!(f, "accessibility document error: {msg}"),
            Self::Pdf(msg) => write!(f, "accessibility PDF structure error: {msg}"),
            Self::OutOfRange(msg) => write!(f, "accessibility page out of range: {msg}"),
        }
    }
}

impl std::error::Error for AccessibilityError {}

/// Convenience result alias for accessibility auditing and remediation.
pub type Result<T> = std::result::Result<T, AccessibilityError>;

/// Outcome status of one PDF/UA or WCAG accessibility check rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccessibilityCheckStatus {
    /// Criterion satisfied.
    Pass,
    /// Criterion violated; automated or manual remediation required.
    Fail,
    /// Criterion requires human visual or semantic verification.
    ManualCheck,
    /// Criterion not applicable to this document (for example bookmarks on a short PDF).
    Skipped,
}

impl AccessibilityCheckStatus {
    /// Short display label for reports and badges.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Fail => "Fail",
            Self::ManualCheck => "Needs Manual Check",
            Self::Skipped => "Skipped",
        }
    }
}

/// One individual rule evaluation inside [`AccessibilityReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessibilityIssue {
    /// Stable rule identifier (e.g. `"doc-title"`, `"doc-lang"`, `"figure-alt"`).
    pub rule_id: String,
    /// Human-readable check name.
    pub title: String,
    /// Evaluation status.
    pub status: AccessibilityCheckStatus,
    /// Observed document details.
    pub details: String,
    /// Optional zero-based page number associated with the finding.
    pub page: Option<usize>,
    /// Suggested remediation step.
    pub remediation_hint: String,
}

/// Full PDF/UA and WCAG 2.1 accessibility audit report returned by [`run_accessibility_check`].
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibilityReport {
    /// Document title from `/Info /Title`, if present and non-empty.
    pub document_title: Option<String>,
    /// Primary BCP-47 document language from Catalog `/Lang`, if set.
    pub document_lang: Option<String>,
    /// Total page count.
    pub page_count: usize,
    /// Whether `/MarkInfo << /Marked true >>` is set in the Catalog.
    pub is_tagged: bool,
    /// Whether `/StructTreeRoot` is present in the Catalog.
    pub has_struct_tree: bool,
    /// Total figures/images detected across the document.
    pub total_figures: usize,
    /// Number of `/Figure` elements with non-empty `/Alt` text.
    pub figures_with_alt: usize,
    /// Minimum sampled WCAG 2.1 text-to-background contrast ratio on page 1, if measurable.
    pub sampled_min_contrast_ratio: Option<f32>,
    /// Ordered rule check results.
    pub issues: Vec<AccessibilityIssue>,
}

impl AccessibilityReport {
    /// Count of rules with [`AccessibilityCheckStatus::Pass`].
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.status == AccessibilityCheckStatus::Pass)
            .count()
    }

    /// Count of rules with [`AccessibilityCheckStatus::Fail`].
    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.status == AccessibilityCheckStatus::Fail)
            .count()
    }

    /// Count of rules with [`AccessibilityCheckStatus::ManualCheck`].
    #[must_use]
    pub fn manual_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.status == AccessibilityCheckStatus::ManualCheck)
            .count()
    }
}

/// One logical reading-order block extracted from a page for inspection or reordering.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingOrderBlock {
    /// Zero-based reading order sequence position on the page.
    pub order_index: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Inferred or assigned PDF structure tag (`"H1"`, `"H2"`, `"P"`, `"Figure"`).
    pub tag: String,
    /// Bounding box in top-down page points.
    pub bbox: PageRect,
    /// Concise preview of the block's text or figure dimensions.
    pub text_preview: String,
}

/// One figure/image item listed for the Alt-Text Wizard ([`list_figure_alt_texts`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FigureAltItem {
    /// Zero-based figure index on `page`.
    pub index: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Placed bounding box in top-down page points.
    pub bbox: PageRect,
    /// Native image width in pixels.
    pub width: u32,
    /// Native image height in pixels.
    pub height: u32,
    /// Existing `/Alt` description from `/StructTreeRoot`, if present.
    pub alt_text: Option<String>,
}

/// Remediation actions passed to [`apply_accessibility_fixes`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccessibilityFixSpec {
    /// Optional document title written to `/Info /Title` and `/ViewerPreferences /DisplayDocTitle`.
    pub title: Option<String>,
    /// Optional BCP-47 language tag (e.g. `"en-US"`, `"ar"`) written to Catalog `/Lang`.
    pub language: Option<String>,
    /// When `true`, builds a `/StructTreeRoot` logical structure tree and marks `/MarkInfo /Marked true`.
    pub autotag_pages: bool,
    /// When `true`, sets `/Tabs /S` (follow structure order) on every page.
    pub set_tab_order_structure: bool,
    /// Map of `(page_index, figure_index)` to alternative text written on `/Figure /Alt`.
    pub alt_texts: BTreeMap<(usize, usize), String>,
    /// Optional per-page custom reading order (permutation of block indices from [`extract_reading_order`]).
    pub reading_order_overrides: BTreeMap<usize, Vec<usize>>,
}

/// Summary returned by [`apply_accessibility_fixes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccessibilityFixReport {
    /// Whether `/Info /Title` was set.
    pub title_updated: bool,
    /// Whether Catalog `/Lang` was set.
    pub language_updated: bool,
    /// Whether `/MarkInfo << /Marked true >>` was written.
    pub marked_tagged: bool,
    /// Number of pages whose `/Tabs /S` or structure elements were updated.
    pub pages_tagged: usize,
    /// Total structure elements written under `/StructTreeRoot`.
    pub struct_elements_written: usize,
    /// Total `/Figure /Alt` descriptions written.
    pub alt_texts_written: usize,
}

/// Runs a comprehensive PDF/UA and WCAG 2.1 accessibility audit on `pdf_path`.
///
/// Checks document title, primary language (`/Lang`), tagged status (`/MarkInfo`), logical
/// structure tree (`/StructTreeRoot`), figure alt-text coverage, bookmarks (for >= 20 pages),
/// screen-reader accessibility permissions, page `/Tabs /S` order, and sampled text contrast.
///
/// # Errors
///
/// Returns [`AccessibilityError`] if `pdf_path` cannot be read or opened.
pub fn run_accessibility_check(pdf_path: impl AsRef<Path>) -> Result<AccessibilityReport> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| AccessibilityError::Io(e.to_string()))?;
    let doc = Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let page_count = doc
        .page_count()
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let store = PdfStore::parse(&bytes).map_err(AccessibilityError::Pdf)?;

    let catalog = store.get_dict(store.root_id).unwrap_or_default();

    // 1. Document Title
    let title_from_info = store
        .info_id
        .and_then(|id| store.get_dict(id))
        .and_then(|d| d.get("Title").and_then(PdfVal::as_text))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let title_from_mupdf = doc
        .pdf_document_properties()
        .ok()
        .flatten()
        .and_then(|p| {
            p.info
                .into_iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("Title"))
                .map(|(_, v)| v)
        })
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let document_title = title_from_info.or(title_from_mupdf);

    // 2. Primary Language (`/Lang`)
    let document_lang = catalog
        .get("Lang")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_text)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    // 3. `/MarkInfo /Marked true`
    let is_tagged = catalog
        .get("MarkInfo")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        .and_then(|d| d.get("Marked"))
        .is_some_and(|v| matches!(v, PdfVal::Bool(true)));

    // 4. `/StructTreeRoot`
    let has_struct_tree = catalog.contains_key("StructTreeRoot");

    // 5. Figure Alt-Text coverage
    let mut total_figures = 0usize;
    for idx in 0..page_count {
        if let Ok(page) = doc.load_page(idx)
            && let Ok(dl) = page.display_list(None)
            && let Ok(imgs) = dl.images(None)
        {
            total_figures += imgs.len();
        }
    }
    let struct_figure_alts = collect_struct_figure_alts(&store);
    let figures_with_alt = struct_figure_alts
        .iter()
        .filter(|a| !a.trim().is_empty())
        .count();

    // 6. Bookmarks
    let bookmark_count = doc.outline().map_or(0, |o| count_outline(&o));

    // 7. Screen-reader permission
    let screen_reader_allowed = match inspect_encryption(&bytes) {
        Ok(Some(desc)) => desc
            .permissions
            .allows(DocumentAction::ExtractAccessibility),
        _ => true,
    };

    // 8. Page `/Tabs /S`
    let page_ids = store.page_ids().unwrap_or_default();
    let pages_with_tabs_s = page_ids
        .iter()
        .filter(|&&pid| {
            store
                .get_dict(pid)
                .and_then(|d| d.get("Tabs").and_then(PdfVal::as_name).map(str::to_owned))
                .as_deref()
                == Some("S")
        })
        .count();

    // 9. Sampled WCAG 2.1 text contrast ratio on page 0
    let sampled_min_contrast_ratio = if page_count > 0 {
        sample_page_min_contrast(&doc, 0)
    } else {
        None
    };

    let mut issues = Vec::with_capacity(9);

    issues.push(AccessibilityIssue {
        rule_id: "doc-title".to_owned(),
        title: "Document Title".to_owned(),
        status: if document_title.is_some() {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: document_title.as_ref().map_or_else(
            || "Missing /Info /Title metadata".to_owned(),
            |t| format!("Title: \"{t}\""),
        ),
        page: None,
        remediation_hint:
            "Set a descriptive document title in Accessibility Fixes or Document Properties."
                .to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "doc-lang".to_owned(),
        title: "Primary Language".to_owned(),
        status: if document_lang.is_some() {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: document_lang.as_ref().map_or_else(
            || "Catalog /Lang entry not set".to_owned(),
            |l| format!("Language: {l}"),
        ),
        page: None,
        remediation_hint: "Specify a BCP-47 language tag such as en-US or ar on the PDF catalog."
            .to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "mark-info".to_owned(),
        title: "Tagged PDF (/MarkInfo)".to_owned(),
        status: if is_tagged {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: if is_tagged {
            "/MarkInfo /Marked is true".to_owned()
        } else {
            "Document is not marked as a Tagged PDF".to_owned()
        },
        page: None,
        remediation_hint: "Run Autotag to write /MarkInfo << /Marked true >> and logical tags."
            .to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "struct-tree".to_owned(),
        title: "Logical Structure Tree".to_owned(),
        status: if has_struct_tree {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: if has_struct_tree {
            "Catalog /StructTreeRoot is present".to_owned()
        } else {
            "No /StructTreeRoot found in document catalog".to_owned()
        },
        page: None,
        remediation_hint:
            "Run Autotag to synthesize Document, Heading, Paragraph, and Figure tags.".to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "figure-alt".to_owned(),
        title: "Figures Alternative Text".to_owned(),
        status: if total_figures == 0 {
            AccessibilityCheckStatus::Skipped
        } else if figures_with_alt >= total_figures {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: if total_figures == 0 {
            "No figures or embedded images found".to_owned()
        } else {
            format!("{figures_with_alt} of {total_figures} figure(s) have /Alt text")
        },
        page: None,
        remediation_hint:
            "Use the Alt-Text Wizard to add descriptive alternative text to every figure."
                .to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "bookmarks".to_owned(),
        title: "Navigation Bookmarks".to_owned(),
        status: if page_count < 20 {
            if bookmark_count > 0 {
                AccessibilityCheckStatus::Pass
            } else {
                AccessibilityCheckStatus::Skipped
            }
        } else if bookmark_count > 0 {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: format!("{bookmark_count} bookmark(s) across {page_count} page(s)"),
        page: None,
        remediation_hint: "Add document bookmarks for documents with 20 or more pages.".to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "permissions".to_owned(),
        title: "Screen Reader Permission".to_owned(),
        status: if screen_reader_allowed {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: if screen_reader_allowed {
            "Assistive technology text extraction is permitted".to_owned()
        } else {
            "PDF security flags block accessibility extraction".to_owned()
        },
        page: None,
        remediation_hint: "Enable accessibility extraction permission in Protect PDF settings."
            .to_owned(),
    });

    issues.push(AccessibilityIssue {
        rule_id: "tab-order".to_owned(),
        title: "Tab Order Follows Structure".to_owned(),
        status: if !page_ids.is_empty() && pages_with_tabs_s == page_ids.len() {
            AccessibilityCheckStatus::Pass
        } else {
            AccessibilityCheckStatus::Fail
        },
        details: format!(
            "{pages_with_tabs_s} of {} page(s) set /Tabs /S",
            page_ids.len()
        ),
        page: None,
        remediation_hint: "Enable 'Set Tab Order to Structure' in Accessibility Fixes.".to_owned(),
    });

    let (contrast_status, contrast_details) = match sampled_min_contrast_ratio {
        Some(ratio) if ratio >= 4.5 => (
            AccessibilityCheckStatus::Pass,
            format!("Sampled minimum contrast ratio {ratio:.2}:1 (meets WCAG AA 4.5:1)"),
        ),
        Some(ratio) if ratio >= 3.0 => (
            AccessibilityCheckStatus::ManualCheck,
            format!("Sampled minimum contrast ratio {ratio:.2}:1 (check normal vs large text)"),
        ),
        Some(ratio) => (
            AccessibilityCheckStatus::Fail,
            format!("Low sampled contrast ratio {ratio:.2}:1 (below WCAG AA 4.5:1)"),
        ),
        None => (
            AccessibilityCheckStatus::ManualCheck,
            "No selectable text glyphs sampled on page 1 for automated contrast check".to_owned(),
        ),
    };
    issues.push(AccessibilityIssue {
        rule_id: "color-contrast".to_owned(),
        title: "Color Contrast (WCAG 2.1 AA)".to_owned(),
        status: contrast_status,
        details: contrast_details,
        page: Some(0),
        remediation_hint: "Ensure body text meets at least 4.5:1 contrast against its background."
            .to_owned(),
    });

    Ok(AccessibilityReport {
        document_title,
        document_lang,
        page_count,
        is_tagged,
        has_struct_tree,
        total_figures,
        figures_with_alt,
        sampled_min_contrast_ratio,
        issues,
    })
}

/// Renders an [`AccessibilityReport`] as a self-contained HTML compliance summary.
#[must_use]
pub fn export_accessibility_report_html(report: &AccessibilityReport) -> String {
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
        body{font-family:sans-serif;max-width:58rem;margin:2rem auto;color:#1e293b}\
        table{width:100%;border-collapse:collapse;margin-top:1rem}\
        th,td{border:1px solid #cbd5e1;padding:8px 10px;text-align:left}\
        th{background:#f1f5f9}\
        .pass{color:#15803d;font-weight:600}\
        .fail{color:#b91c1c;font-weight:600}\
        .manual{color:#b45309;font-weight:600}\
        .skip{color:#64748b}\
        </style></head><body><h1>PDF/UA &amp; WCAG Accessibility Report</h1>",
    );
    let _ = writeln!(
        html,
        "<p>Pages: {} | Passed: {} | Failed: {} | Manual checks: {}</p>",
        report.page_count,
        report.passed_count(),
        report.failed_count(),
        report.manual_count()
    );
    html.push_str(
        "<table><thead><tr><th>Rule</th><th>Status</th><th>Details</th><th>Remediation</th></tr></thead><tbody>",
    );
    for issue in &report.issues {
        let cls = match issue.status {
            AccessibilityCheckStatus::Pass => "pass",
            AccessibilityCheckStatus::Fail => "fail",
            AccessibilityCheckStatus::ManualCheck => "manual",
            AccessibilityCheckStatus::Skipped => "skip",
        };
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td class=\"{cls}\">{}</td><td>{}</td><td>{}</td></tr>",
            esc_html(&issue.title),
            issue.status.label(),
            esc_html(&issue.details),
            esc_html(&issue.remediation_hint)
        );
    }
    html.push_str("</tbody></table></body></html>");
    html
}

/// Extracts logical reading-order blocks (headings, paragraphs, and figures) from `page` of `pdf_path`.
///
/// # Errors
///
/// Returns [`AccessibilityError`] if MuPDF cannot open `pdf_path` or `page` is out of range.
pub fn extract_reading_order(
    pdf_path: impl AsRef<Path>,
    page: usize,
) -> Result<Vec<ReadingOrderBlock>> {
    let doc = Document::open(pdf_path.as_ref())
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    if page >= count {
        return Err(AccessibilityError::OutOfRange(format!(
            "page {page} out of range (page count {count})"
        )));
    }
    extract_page_reading_order(&doc, page)
}

/// Lists all figures/images across `pdf_path` paired with any existing `/Alt` text found in the
/// document's `/StructTreeRoot`.
///
/// # Errors
///
/// Returns [`AccessibilityError`] if `pdf_path` cannot be read or opened.
pub fn list_figure_alt_texts(pdf_path: impl AsRef<Path>) -> Result<Vec<FigureAltItem>> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| AccessibilityError::Io(e.to_string()))?;
    let doc = Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let store = PdfStore::parse(&bytes).map_err(AccessibilityError::Pdf)?;
    let existing_alts = collect_struct_figure_alts(&store);

    let count = doc
        .page_count()
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let mut items = Vec::new();
    let mut global_idx = 0usize;

    for page_idx in 0..count {
        let page = doc
            .load_page(page_idx)
            .map_err(|e| AccessibilityError::Document(e.to_string()))?;
        let imgs = page
            .display_list(None)
            .and_then(|dl| dl.images(None))
            .unwrap_or_default();
        for (fig_idx, img) in imgs.iter().enumerate() {
            let alt = existing_alts
                .get(global_idx)
                .cloned()
                .filter(|s| !s.trim().is_empty());
            items.push(FigureAltItem {
                index: fig_idx,
                page: page_idx,
                bbox: img.bounds(),
                width: img.width(),
                height: img.height(),
                alt_text: alt,
            });
            global_idx += 1;
        }
    }
    Ok(items)
}

/// Applies accessibility remediations (`spec`) to `pdf_path` and writes the remediated PDF to
/// `out_path` (`/Info /Title`, Catalog `/Lang`, `/ViewerPreferences /DisplayDocTitle`,
/// `/MarkInfo << /Marked true >>`, page `/Tabs /S`, and `/StructTreeRoot` with `/Alt` descriptions).
///
/// # Errors
///
/// Returns [`AccessibilityError`] if reading, parsing, autotagging, or writing fails.
pub fn apply_accessibility_fixes(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    spec: &AccessibilityFixSpec,
) -> Result<AccessibilityFixReport> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| AccessibilityError::Io(e.to_string()))?;
    let doc = Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let mut store = PdfStore::parse(&bytes).map_err(AccessibilityError::Pdf)?;
    let page_ids = store.page_ids().map_err(AccessibilityError::Pdf)?;
    let mut catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| AccessibilityError::Pdf("catalog missing".to_owned()))?;

    let mut report = AccessibilityFixReport::default();

    // 1. Document Title + ViewerPreferences /DisplayDocTitle
    if let Some(title) = spec
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let info_id = store.info_id.unwrap_or_else(|| {
            let id = store.alloc_id();
            store.info_id = Some(id);
            id
        });
        let mut info = store.get_dict(info_id).unwrap_or_default();
        info.insert("Title".into(), PdfVal::Str(title.as_bytes().to_vec()));
        store.set(info_id, PdfVal::Dict(info));

        let mut vp = catalog
            .get("ViewerPreferences")
            .and_then(|v| store.resolve(v))
            .and_then(PdfVal::as_dict)
            .cloned()
            .unwrap_or_default();
        vp.insert("DisplayDocTitle".into(), PdfVal::Bool(true));
        catalog.insert("ViewerPreferences".into(), PdfVal::Dict(vp));
        report.title_updated = true;
    }

    // 2. Catalog `/Lang`
    if let Some(lang) = spec
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        catalog.insert("Lang".into(), PdfVal::Str(lang.as_bytes().to_vec()));
        report.language_updated = true;
    }

    // 3. Page `/Tabs /S`
    if spec.set_tab_order_structure || spec.autotag_pages {
        for &pid in &page_ids {
            if let Some(mut pdict) = store.get_dict(pid) {
                pdict.insert("Tabs".into(), PdfVal::Name("S".into()));
                store.set(pid, PdfVal::Dict(pdict));
            }
        }
    }

    // 4. Autotag + `/MarkInfo` + `/StructTreeRoot` + `/Alt`
    let should_write_struct = spec.autotag_pages
        || !spec.alt_texts.is_empty()
        || !spec.reading_order_overrides.is_empty();

    if should_write_struct {
        let mut mark_info = BTreeMap::new();
        mark_info.insert("Marked".into(), PdfVal::Bool(true));
        catalog.insert("MarkInfo".into(), PdfVal::Dict(mark_info));
        report.marked_tagged = true;

        let struct_root_id = store.alloc_id();
        let doc_elem_id = store.alloc_id();
        let mut child_refs = Vec::new();

        for (page_idx, &page_id) in page_ids.iter().enumerate() {
            let mut blocks = extract_page_reading_order(&doc, page_idx).unwrap_or_default();
            if let Some(custom_order) = spec.reading_order_overrides.get(&page_idx) {
                let mut reordered = Vec::with_capacity(blocks.len());
                for &idx in custom_order {
                    if let Some(b) = blocks.get(idx) {
                        reordered.push(b.clone());
                    }
                }
                for (idx, b) in blocks.iter().enumerate() {
                    if !custom_order.contains(&idx) {
                        reordered.push(b.clone());
                    }
                }
                blocks = reordered;
            }

            let mut fig_counter = 0usize;
            for block in &blocks {
                let elem_id = store.alloc_id();
                let mut elem = BTreeMap::new();
                elem.insert("Type".into(), PdfVal::Name("StructElem".into()));
                elem.insert("S".into(), PdfVal::Name(block.tag.clone()));
                elem.insert("P".into(), PdfVal::Ref(doc_elem_id, 0));
                elem.insert("Pg".into(), PdfVal::Ref(page_id, 0));
                if block.tag == "Figure" {
                    if let Some(alt) = spec.alt_texts.get(&(page_idx, fig_counter))
                        && !alt.trim().is_empty()
                    {
                        elem.insert("Alt".into(), PdfVal::Str(alt.as_bytes().to_vec()));
                        report.alt_texts_written += 1;
                    }
                    fig_counter += 1;
                } else if !block.text_preview.is_empty() {
                    elem.insert(
                        "ActualText".into(),
                        PdfVal::Str(block.text_preview.as_bytes().to_vec()),
                    );
                }
                store.set(elem_id, PdfVal::Dict(elem));
                child_refs.push(PdfVal::Ref(elem_id, 0));
                report.struct_elements_written += 1;
            }

            // Include any caller-specified alt texts beyond detected figure count on this page.
            for (&(p_idx, f_idx), alt) in &spec.alt_texts {
                if p_idx == page_idx && f_idx >= fig_counter && !alt.trim().is_empty() {
                    let elem_id = store.alloc_id();
                    let mut elem = BTreeMap::new();
                    elem.insert("Type".into(), PdfVal::Name("StructElem".into()));
                    elem.insert("S".into(), PdfVal::Name("Figure".into()));
                    elem.insert("P".into(), PdfVal::Ref(doc_elem_id, 0));
                    elem.insert("Pg".into(), PdfVal::Ref(page_id, 0));
                    elem.insert("Alt".into(), PdfVal::Str(alt.as_bytes().to_vec()));
                    store.set(elem_id, PdfVal::Dict(elem));
                    child_refs.push(PdfVal::Ref(elem_id, 0));
                    report.struct_elements_written += 1;
                    report.alt_texts_written += 1;
                }
            }

            report.pages_tagged += 1;
        }

        let mut doc_elem = BTreeMap::new();
        doc_elem.insert("Type".into(), PdfVal::Name("StructElem".into()));
        doc_elem.insert("S".into(), PdfVal::Name("Document".into()));
        doc_elem.insert("P".into(), PdfVal::Ref(struct_root_id, 0));
        doc_elem.insert("K".into(), PdfVal::Array(child_refs));
        store.set(doc_elem_id, PdfVal::Dict(doc_elem));
        report.struct_elements_written += 1;

        let mut struct_root = BTreeMap::new();
        struct_root.insert("Type".into(), PdfVal::Name("StructTreeRoot".into()));
        struct_root.insert("K".into(), PdfVal::Ref(doc_elem_id, 0));
        store.set(struct_root_id, PdfVal::Dict(struct_root));

        catalog.insert("StructTreeRoot".into(), PdfVal::Ref(struct_root_id, 0));
    }

    store.set(store.root_id, PdfVal::Dict(catalog));
    let out_bytes = store.save_clean();
    crate::cert_sign::write_file_atomically(out_path.as_ref(), &out_bytes)
        .map_err(|e| AccessibilityError::Io(e.to_string()))?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn extract_page_reading_order(doc: &Document, page: usize) -> Result<Vec<ReadingOrderBlock>> {
    let loaded = doc
        .load_page(page)
        .map_err(|e| AccessibilityError::Document(e.to_string()))?;
    let layout = loaded
        .text(None)
        .map_err(|e| AccessibilityError::Document(e.to_string()))?
        .layout();

    let mut raw_blocks: Vec<(PageRect, String, String)> = Vec::new();

    for block in &layout.blocks {
        let lines = layout.lines.get(block.lines.clone()).unwrap_or(&[]);
        let mut text = String::new();
        let mut max_size = 0.0f32;
        for line in lines {
            let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
            for ch in chars {
                text.push(ch.c);
                if ch.size.is_finite() {
                    max_size = max_size.max(ch.size);
                }
            }
            text.push(' ');
        }
        let preview = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if preview.is_empty() {
            continue;
        }
        let tag = if max_size >= 18.0 && preview.len() <= 120 {
            "H1"
        } else if max_size >= 14.0 && preview.len() <= 120 {
            "H2"
        } else {
            "P"
        };
        let short: String = preview.chars().take(100).collect();
        raw_blocks.push((block.bbox, tag.to_owned(), short));
    }

    if let Ok(dl) = loaded.display_list(None)
        && let Ok(imgs) = dl.images(None)
    {
        for img in imgs {
            raw_blocks.push((
                img.bounds(),
                "Figure".to_owned(),
                format!("Image ({}x{} px)", img.width(), img.height()),
            ));
        }
    }

    raw_blocks.sort_by(|a, b| {
        let row_a = (a.0.y0 / 12.0).round() as i32;
        let row_b = (b.0.y0 / 12.0).round() as i32;
        row_a.cmp(&row_b).then_with(|| a.0.x0.total_cmp(&b.0.x0))
    });

    Ok(raw_blocks
        .into_iter()
        .enumerate()
        .map(|(idx, (bbox, tag, text_preview))| ReadingOrderBlock {
            order_index: idx,
            page,
            tag,
            bbox,
            text_preview,
        })
        .collect())
}

fn collect_struct_figure_alts(store: &PdfStore) -> Vec<String> {
    let mut alts = Vec::new();
    for val in store.objects.values() {
        if let Some(dict) = val.as_dict()
            && dict.get("S").and_then(PdfVal::as_name) == Some("Figure")
            && let Some(alt) = dict.get("Alt").and_then(PdfVal::as_text)
        {
            alts.push(alt);
        }
    }
    alts
}

fn count_outline(items: &[ecclesia_mupdf::OutlineItem]) -> usize {
    items.iter().map(|i| 1 + count_outline(&i.children)).sum()
}

fn sample_page_min_contrast(doc: &Document, page_idx: usize) -> Option<f32> {
    let page = doc.load_page(page_idx).ok()?;
    let layout = page.text(None).ok()?.layout();
    if layout.chars.is_empty() {
        return None;
    }
    let pix = page.render(&Matrix::IDENTITY, Background::White).ok()?;
    let w = pix.width() as i32;
    let h = pix.height() as i32;
    if w < 4 || h < 4 {
        return None;
    }
    let stride = pix.stride();
    let comp = pix.components();
    if comp < 3 {
        return None;
    }
    let samples = pix.samples();

    let pixel_rel_lum = |x: i32, y: i32| -> f32 {
        let cx = x.clamp(0, w - 1) as usize;
        let cy = y.clamp(0, h - 1) as usize;
        let base = cy * stride + cx * comp;
        relative_luminance(samples[base], samples[base + 1], samples[base + 2])
    };

    let mut min_ratio: Option<f32> = None;
    let step = (layout.chars.len() / 24).max(1);
    for ch in layout.chars.iter().step_by(step) {
        if ch.c.is_whitespace() {
            continue;
        }
        let r = ch.quad.bounds();
        let x0 = (r.x0.floor() as i32).clamp(0, w - 1);
        let y0 = (r.y0.floor() as i32).clamp(0, h - 1);
        let x1 = (r.x1.ceil() as i32).clamp(x0 + 1, w);
        let y1 = (r.y1.ceil() as i32).clamp(y0 + 1, h);

        let mut darkest = 1.0f32;
        let mut brightest = 0.0f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let lum = pixel_rel_lum(x, y);
                darkest = darkest.min(lum);
                brightest = brightest.max(lum);
            }
        }
        // Only count boxes that actually contain glyph ink contrast against background.
        if (brightest - darkest) > 0.02 {
            let ratio = (brightest + 0.05) / (darkest + 0.05);
            min_ratio = Some(min_ratio.map_or(ratio, |cur| cur.min(ratio)));
        }
    }
    min_ratio
}

fn relative_luminance(r: u8, g: u8, b: u8) -> f32 {
    let linear = |c: u8| -> f32 {
        let s = f32::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ecclesia_accessibility_{}_{name}",
            std::process::id()
        ))
    }

    #[test]
    fn audits_remediates_autotags_and_exports_html_report() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 500.0,
            height: 600.0,
            content: "\
                BT /F1 20 Tf 40 540 Td (Accessible Title) Tj ET\n\
                BT /F1 12 Tf 40 490 Td (Clear black paragraph text on white background.) Tj ET\n"
                .into(),
            crop_box: None,
        });
        let raw_pdf = builder.build().expect("pdf");
        let in_path = temp_path("raw.pdf");
        let fixed_path = temp_path("fixed.pdf");
        fs::write(&in_path, &raw_pdf).expect("write");

        let before = run_accessibility_check(&in_path).expect("audit before");
        assert!(!before.is_tagged);
        assert!(!before.has_struct_tree);
        assert!(before.failed_count() >= 4);

        let order = extract_reading_order(&in_path, 0).expect("reading order");
        assert!(order.len() >= 2);
        assert_eq!(order[0].tag, "H1");

        let mut alt_texts = BTreeMap::new();
        alt_texts.insert((0, 0), "Company architectural diagram".to_owned());

        let fix_spec = AccessibilityFixSpec {
            title: Some("Annual Engineering Report".to_owned()),
            language: Some("en-US".to_owned()),
            autotag_pages: true,
            set_tab_order_structure: true,
            alt_texts,
            reading_order_overrides: BTreeMap::new(),
        };
        let fix_rep = apply_accessibility_fixes(&in_path, &fixed_path, &fix_spec).expect("fix");
        assert!(fix_rep.title_updated);
        assert!(fix_rep.language_updated);
        assert!(fix_rep.marked_tagged);
        assert!(fix_rep.struct_elements_written >= 3);

        let after = run_accessibility_check(&fixed_path).expect("audit after");
        assert!(after.is_tagged);
        assert!(after.has_struct_tree);
        assert_eq!(after.document_lang.as_deref(), Some("en-US"));
        assert_eq!(
            after.document_title.as_deref(),
            Some("Annual Engineering Report")
        );
        assert_eq!(after.failed_count(), 0, "issues: {:?}", after.issues);

        let html = export_accessibility_report_html(&after);
        assert!(html.contains("PDF/UA &amp; WCAG Accessibility Report"));
        assert!(html.contains("Pass"));

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&fixed_path);
    }

    #[test]
    fn audits_corpus_zlib_manual_without_panicking() {
        let corpus =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        if corpus.exists() {
            let report = run_accessibility_check(&corpus).expect("audit zlib manual");
            assert!(report.page_count >= 1);
            assert!(!report.issues.is_empty());
        }
    }
}
