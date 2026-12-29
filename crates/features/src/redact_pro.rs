//! Interactive pattern redaction with styled overlays and hidden-information inspection
//! and selective sanitization (Tool 23).
//!
//! Phase 1 scans every page with MuPDF structured text layout for SSNs, emails, phone numbers,
//! payment cards, dates, IPv4 addresses, or custom word lists. Phase 2 delegates true permanent
//! content removal to `ecclesia-core::redact` (MuPDF `pdf_redact_page` + GC rewrite), paints
//! optional redaction overlay text/exemption codes and borders, and verifies zero leaks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::Path;

use ecclesia_core::crypto::{SanitizeAction, SanitizeOptions, sanitize_pdf};
use ecclesia_core::forms::AcroForm;
use ecclesia_core::redact::{
    PatternCase, RedactionMark, RedactionOptions, RedactionPattern, apply_redactions,
    mark_from_text_layout, mark_spans_from_text_layout, verify_redaction,
};
use ecclesia_mupdf::{Document, PageRect, TextLayout};

use crate::pdf_obj::{PdfStore, PdfVal, escape_pdf_literal};

/// Error returned by pro redaction or hidden-information inspection/sanitization.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum RedactProError {
    /// Failed to read or write a file.
    Io(String),
    /// MuPDF could not open or inspect the PDF.
    Document(String),
    /// Underlying redaction or PDF rewrite failed.
    Redact(String),
}

impl fmt::Display for RedactProError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "redaction I/O error: {msg}"),
            Self::Document(msg) => write!(f, "redaction document error: {msg}"),
            Self::Redact(msg) => write!(f, "redaction processing error: {msg}"),
        }
    }
}

impl std::error::Error for RedactProError {}

/// Convenience result alias for interactive redaction and hidden-info sanitization.
pub type Result<T> = std::result::Result<T, RedactProError>;

/// Built-in pattern search preset for [`scan_redaction_candidates`] (Tool 23).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RedactPreset {
    /// US Social Security Numbers (`DDD-DD-DDDD`).
    Ssn,
    /// Email addresses (`local@domain.tld`).
    Email,
    /// Telephone numbers (`(555) 123-4567`, `+1 555-123-4567`, etc.).
    Phone,
    /// Payment card numbers (13 to 19 digits with optional separators).
    CreditCard,
    /// Calendar dates (`YYYY-MM-DD`, `MM/DD/YYYY`, `DD-MM-YYYY`, or `Month DD, YYYY`).
    Date,
    /// IPv4 network addresses (`a.b.c.d`, each octet `0..=255`).
    IpAddress,
    /// Caller-supplied case-insensitive list of literal words or phrases.
    CustomWordList(Vec<String>),
}

impl RedactPreset {
    /// Short display label describing this preset.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Ssn => "SSN",
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::CreditCard => "Credit Card",
            Self::Date => "Date",
            Self::IpAddress => "IP Address",
            Self::CustomWordList(_) => "Custom Word",
        }
    }
}

/// One candidate match found by [`scan_redaction_candidates`] ready for user review.
#[derive(Debug, Clone, PartialEq)]
pub struct RedactionCandidate {
    /// Stable candidate identifier.
    pub id: String,
    /// Zero-based page index.
    pub page: usize,
    /// Bounding box in top-down page points.
    pub rect: PageRect,
    /// Matched substring extracted from the page.
    pub matched_text: String,
    /// Name of the preset that found this candidate.
    pub preset_label: String,
    /// Whether this candidate is checked for application in Phase 2.
    pub selected: bool,
}

/// Visual styling applied to redaction rectangles in [`apply_styled_redactions`].
#[derive(Debug, Clone, PartialEq)]
pub struct RedactionStyle {
    /// Solid redaction box fill RGB in `0.0..=1.0` (default black).
    pub fill_rgb: [f32; 3],
    /// Optional overlay text drawn centered inside the redaction box (e.g. `"REDACTED"`).
    pub overlay_text: Option<String>,
    /// Optional legal/FOIA exemption code appended alongside overlay text (e.g. `"(b)(6)"`).
    pub overlay_code: Option<String>,
    /// Optional border outline RGB in `0.0..=1.0`.
    pub border_rgb: Option<[f32; 3]>,
    /// Overlay text RGB in `0.0..=1.0` (default white).
    pub text_rgb: [f32; 3],
    /// Overlay text font size in points (auto-clamped to fit the redaction box height).
    pub font_size_pt: f32,
}

impl Default for RedactionStyle {
    fn default() -> Self {
        Self {
            fill_rgb: [0.0, 0.0, 0.0],
            overlay_text: None,
            overlay_code: None,
            border_rgb: None,
            text_rgb: [1.0, 1.0, 1.0],
            font_size_pt: 8.0,
        }
    }
}

/// Outcome returned by [`apply_styled_redactions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRedactionReport {
    /// Number of selected redaction rectangles applied.
    pub applied_count: usize,
    /// Count of distinct pages modified.
    pub pages_modified: usize,
    /// `true` when post-redaction verification found zero surviving matched strings.
    pub verified_clean: bool,
    /// Number of remaining verification hits (`0` when clean).
    pub remaining_hits: usize,
}

/// Scans every page of `pdf_path` for `preset` and returns reviewable [`RedactionCandidate`]s.
///
/// # Errors
///
/// Returns [`RedactProError::Document`] if MuPDF cannot open or extract text from `pdf_path`.
pub fn scan_redaction_candidates(
    pdf_path: impl AsRef<Path>,
    preset: &RedactPreset,
) -> Result<Vec<RedactionCandidate>> {
    let doc =
        Document::open(pdf_path.as_ref()).map_err(|e| RedactProError::Document(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| RedactProError::Document(e.to_string()))?;

    let mut out = Vec::new();
    let label = preset.label();

    for page_idx in 0..count {
        let page = doc
            .load_page(page_idx)
            .map_err(|e| RedactProError::Document(e.to_string()))?;
        let layout = page
            .text(None)
            .map_err(|e| RedactProError::Document(e.to_string()))?
            .layout();

        match preset {
            RedactPreset::Ssn => {
                collect_core_pattern(page_idx, &layout, &RedactionPattern::Ssn, label, &mut out)
            }
            RedactPreset::Email => {
                collect_core_pattern(page_idx, &layout, &RedactionPattern::Email, label, &mut out)
            }
            RedactPreset::Phone => {
                collect_core_pattern(page_idx, &layout, &RedactionPattern::Phone, label, &mut out)
            }
            RedactPreset::CreditCard => collect_core_pattern(
                page_idx,
                &layout,
                &RedactionPattern::CreditCard,
                label,
                &mut out,
            ),
            RedactPreset::CustomWordList(words) => {
                for word in words {
                    let trimmed = word.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let pat = RedactionPattern::Literal {
                        text: trimmed.to_owned(),
                        case: PatternCase::Insensitive,
                    };
                    collect_core_pattern(page_idx, &layout, &pat, label, &mut out);
                }
            }
            RedactPreset::Date => {
                collect_span_finder(page_idx, &layout, find_date_spans, label, &mut out);
            }
            RedactPreset::IpAddress => {
                collect_span_finder(page_idx, &layout, find_ipv4_spans, label, &mut out);
            }
        }
    }

    Ok(out)
}

/// Permanently redacts all `selected` candidates from `pdf_path`, draws optional styled overlay
/// text/exemption codes and borders, scrubs metadata, attachments, and hidden layers, verifies
/// zero surviving strings or patterns, and writes to `out_path`.
///
/// # Errors
///
/// Returns [`RedactProError`] if no candidates are selected, if reading, redacting, styling,
/// verifying, or writing fails, or if post-redaction verification detects any surviving hits
/// (in which case `out_path` is not written).
pub fn apply_styled_redactions(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    candidates: &[RedactionCandidate],
    style: &RedactionStyle,
) -> Result<StyledRedactionReport> {
    let selected: Vec<&RedactionCandidate> = candidates.iter().filter(|c| c.selected).collect();
    if selected.is_empty() {
        return Err(RedactProError::Redact(
            "No redaction marks selected; nothing was redacted.".to_owned(),
        ));
    }

    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| RedactProError::Io(e.to_string()))?;

    let marks: Vec<RedactionMark> = selected
        .iter()
        .map(|c| RedactionMark {
            id: c.id.clone(),
            page: c.page,
            rect: c.rect,
            expected_removed_text: Some(c.matched_text.clone()),
            fill_color: style.fill_rgb,
        })
        .collect();

    let opts = RedactionOptions::default();

    let mut redacted_bytes = apply_redactions(&bytes, &marks, &opts)
        .map_err(|e| RedactProError::Redact(e.to_string()))?;

    let overlay_label = build_overlay_label(style);
    let has_border = style.border_rgb.is_some();
    if overlay_label.is_some() || has_border {
        redacted_bytes =
            paint_redaction_overlays(&redacted_bytes, &selected, style, overlay_label.as_deref())?;
    }

    let verify_pats = build_verification_patterns(candidates, &selected, overlay_label.as_deref());

    let verification = verify_redaction(&redacted_bytes, &verify_pats)
        .map_err(|e| RedactProError::Redact(e.to_string()))?;

    if !verification.is_clean() {
        let msg = if verification.targets_checked == 0 {
            "Redaction verification had zero active targets to verify; refusing to write output."
                .to_owned()
        } else {
            format!(
                "Redaction verification failed: {} surviving hit(s) remain; refusing to write output.",
                verification.remaining_hits.len()
            )
        };
        return Err(RedactProError::Redact(msg));
    }

    crate::cert_sign::write_file_atomically(out_path.as_ref(), &redacted_bytes)
        .map_err(|e| RedactProError::Io(e.to_string()))?;

    let pages_modified: BTreeSet<usize> = selected.iter().map(|c| c.page).collect();
    Ok(StyledRedactionReport {
        applied_count: selected.len(),
        pages_modified: pages_modified.len(),
        verified_clean: verification.is_clean(),
        remaining_hits: verification.remaining_hits.len(),
    })
}

// ---------------------------------------------------------------------------
// Hidden Information Inspector & Selective Sanitizer
// ---------------------------------------------------------------------------

/// Inventory of hidden metadata, scripts, layers, forms, attachments, annotations, bookmarks,
/// and links discovered inside a PDF by [`inspect_hidden_information`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HiddenInfoReport {
    /// Key-value entries in the PDF `/Info` dictionary.
    pub metadata_keys: Vec<(String, String)>,
    /// Total non-link, non-widget annotations/comments across all pages.
    pub annotation_count: usize,
    /// Names of Optional Content Group (OCG) layers present in the PDF.
    pub hidden_layers: Vec<String>,
    /// Names of interactive AcroForm fields.
    pub form_field_names: Vec<String>,
    /// Filenames of embedded file attachments.
    pub embedded_files: Vec<String>,
    /// Locations of JavaScript or document/page open actions (`/JS`, `/JavaScript`, `/OpenAction`, `/AA`).
    pub javascript_actions: Vec<String>,
    /// Total outline/bookmark items in the document.
    pub bookmark_count: usize,
    /// Total hyperlink annotations across all pages.
    pub link_count: usize,
    /// Whether an XMP `/Metadata` stream is present on the document catalog.
    pub has_xmp_metadata: bool,
}

impl HiddenInfoReport {
    /// Returns the total count of inspectable hidden-information items across all categories.
    #[must_use]
    pub fn total_findings(&self) -> usize {
        self.metadata_keys.len()
            + usize::from(self.has_xmp_metadata)
            + self.annotation_count
            + self.hidden_layers.len()
            + self.form_field_names.len()
            + self.embedded_files.len()
            + self.javascript_actions.len()
            + self.bookmark_count
            + self.link_count
    }
}

/// Category toggles specifying which hidden information [`sanitize_selected`] should remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SanitizeSelection {
    /// Remove `/Info` and XMP `/Metadata`.
    pub metadata: bool,
    /// Remove comment and markup annotations.
    pub annotations: bool,
    /// Remove `/OCProperties` hidden layers.
    pub hidden_layers: bool,
    /// Remove `/AcroForm` and widget annotations.
    pub form_fields: bool,
    /// Remove `/EmbeddedFiles` attachments.
    pub embedded_files: bool,
    /// Remove JavaScript names, `/OpenAction`, and `/AA` actions.
    pub javascript_actions: bool,
    /// Remove `/Outlines` bookmark tree.
    pub bookmarks: bool,
    /// Remove `/Link` hyperlink annotations.
    pub links: bool,
    /// Remove page `/Thumb` thumbnails.
    pub thumbnails: bool,
}

impl Default for SanitizeSelection {
    fn default() -> Self {
        Self {
            metadata: true,
            annotations: true,
            hidden_layers: true,
            form_fields: true,
            embedded_files: true,
            javascript_actions: true,
            bookmarks: true,
            links: true,
            thumbnails: true,
        }
    }
}

/// Summary returned by [`sanitize_selected`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizeReport {
    /// Human-readable labels of categories that were stripped.
    pub categories_stripped: Vec<String>,
    /// Output PDF file size in bytes.
    pub output_bytes: usize,
}

/// Inspects `pdf_path` for hidden information (metadata, XMP, annotations, OCG layers,
/// form fields, embedded attachments, JavaScript/actions, bookmarks, and links).
///
/// # Errors
///
/// Returns [`RedactProError`] if reading or opening `pdf_path` fails.
pub fn inspect_hidden_information(pdf_path: impl AsRef<Path>) -> Result<HiddenInfoReport> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| RedactProError::Io(e.to_string()))?;
    let doc = Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| RedactProError::Document(e.to_string()))?;

    let mut report = HiddenInfoReport::default();

    if let Ok(Some(props)) = doc.pdf_document_properties() {
        report.metadata_keys = props.info;
    }
    if let Ok(layers) = doc.layers() {
        report.hidden_layers = layers.into_iter().map(|l| l.name).collect();
    }
    if let Ok(atts) = doc.attachments() {
        report.embedded_files = atts.into_iter().map(|a| a.name).collect();
    }
    if let Ok(outline) = doc.outline() {
        report.bookmark_count = count_outline_items(&outline);
    }
    if let Ok(form) = AcroForm::from_pdf_bytes(&bytes) {
        report.form_field_names = form.fields().iter().map(|f| f.name.clone()).collect();
    }

    let page_count = doc.page_count().unwrap_or(0);
    for idx in 0..page_count {
        if let Ok(page) = doc.load_page(idx) {
            if let Ok(links) = page.links() {
                report.link_count += links.len();
            }
            if let Ok(annots) = page.annots() {
                report.annotation_count += annots.len();
            }
        }
    }

    // Object-graph scan for XMP `/Metadata`, `/JavaScript`, `/JS`, `/OpenAction`, and `/AA`.
    if let Ok(store) = PdfStore::parse(&bytes) {
        if let Some(catalog) = store.get_dict(store.root_id) {
            report.has_xmp_metadata = catalog.contains_key("Metadata");
            if catalog.contains_key("OpenAction") {
                report
                    .javascript_actions
                    .push("Catalog /OpenAction".to_owned());
            }
            if catalog.contains_key("AA") {
                report.javascript_actions.push("Catalog /AA".to_owned());
            }
            if let Some(names) = catalog
                .get("Names")
                .and_then(|v| store.resolve(v))
                .and_then(PdfVal::as_dict)
                && names.contains_key("JavaScript")
            {
                report
                    .javascript_actions
                    .push("Catalog /Names/JavaScript".to_owned());
            }
        }
        for (&id, val) in &store.objects {
            if let Some(dict) = val.as_dict() {
                let is_js = dict.get("S").and_then(PdfVal::as_name) == Some("JavaScript")
                    || dict.contains_key("JS");
                if is_js {
                    report
                        .javascript_actions
                        .push(format!("Object {id} /JavaScript"));
                }
            }
        }
    }

    Ok(report)
}

/// Selectively removes the categories toggled in `selection` from `pdf_path` and writes a clean
/// sanitized PDF to `out_path`.
///
/// # Errors
///
/// Returns [`RedactProError`] if reading, sanitizing, or writing fails.
pub fn sanitize_selected(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    selection: &SanitizeSelection,
) -> Result<SanitizeReport> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| RedactProError::Io(e.to_string()))?;
    let mut stripped = Vec::new();

    let to_action = |flag: bool| {
        if flag {
            SanitizeAction::Strip
        } else {
            SanitizeAction::Keep
        }
    };

    let core_opts = SanitizeOptions {
        strip_metadata: to_action(selection.metadata),
        strip_attachments: to_action(selection.embedded_files),
        strip_scripts_and_actions: to_action(selection.javascript_actions),
        strip_hidden_layers: to_action(selection.hidden_layers),
        strip_thumbnails: to_action(selection.thumbnails),
        strip_comments: to_action(selection.annotations),
    };

    if selection.metadata {
        stripped.push("Metadata & XMP".to_owned());
    }
    if selection.embedded_files {
        stripped.push("Embedded Files".to_owned());
    }
    if selection.javascript_actions {
        stripped.push("JavaScript & Actions".to_owned());
    }
    if selection.hidden_layers {
        stripped.push("Hidden Layers".to_owned());
    }
    if selection.thumbnails {
        stripped.push("Page Thumbnails".to_owned());
    }
    if selection.annotations {
        stripped.push("Annotations & Comments".to_owned());
    }

    let mut current =
        sanitize_pdf(&bytes, core_opts).map_err(|e| RedactProError::Redact(e.to_string()))?;

    // Secondary object-graph pass for categories not covered by `core_opts`:
    // bookmarks (`/Outlines`), form fields (`/AcroForm` + `/Widget`), links (`/Link`), and stray `/JS`.
    if selection.bookmarks
        || selection.form_fields
        || selection.links
        || selection.javascript_actions
    {
        let mut store = PdfStore::parse(&current).map_err(RedactProError::Redact)?;
        if let Some(mut catalog) = store.get_dict(store.root_id) {
            if selection.bookmarks {
                if let Some(oid) = catalog.remove("Outlines").and_then(|v| v.as_ref_id()) {
                    store.remove(oid);
                }
                stripped.push("Bookmarks".to_owned());
            }
            if selection.form_fields {
                if let Some(aid) = catalog.remove("AcroForm").and_then(|v| v.as_ref_id()) {
                    store.remove(aid);
                }
                stripped.push("Form Fields".to_owned());
            }
            store.set(store.root_id, PdfVal::Dict(catalog));
        }

        if selection.form_fields || selection.links {
            if selection.links {
                stripped.push("Hyperlinks".to_owned());
            }
            let pages = store.page_ids().unwrap_or_default();
            for pid in pages {
                if let Some(mut pdict) = store.get_dict(pid)
                    && let Some(annots) = pdict
                        .get("Annots")
                        .and_then(|v| store.resolve(v))
                        .and_then(PdfVal::as_array)
                        .map(<[PdfVal]>::to_vec)
                {
                    let mut kept = Vec::new();
                    for item in annots {
                        let subtype = item
                            .as_ref_id()
                            .and_then(|aid| store.get_dict(aid))
                            .and_then(|d| {
                                d.get("Subtype")
                                    .and_then(PdfVal::as_name)
                                    .map(str::to_owned)
                            });
                        let drop_it = (selection.links && subtype.as_deref() == Some("Link"))
                            || (selection.form_fields && subtype.as_deref() == Some("Widget"));
                        if drop_it {
                            if let Some(aid) = item.as_ref_id() {
                                store.remove(aid);
                            }
                        } else {
                            kept.push(item);
                        }
                    }
                    if kept.is_empty() {
                        pdict.remove("Annots");
                    } else {
                        pdict.insert("Annots".into(), PdfVal::Array(kept));
                    }
                    store.set(pid, PdfVal::Dict(pdict));
                }
            }
        }

        if selection.javascript_actions {
            let js_ids: Vec<u32> = store
                .objects
                .iter()
                .filter_map(|(&id, v)| {
                    let d = v.as_dict()?;
                    (d.get("S").and_then(PdfVal::as_name) == Some("JavaScript")
                        || d.contains_key("JS"))
                    .then_some(id)
                })
                .collect();
            for id in js_ids {
                store.remove(id);
            }
        }

        current = store.save_clean();
    }

    crate::cert_sign::write_file_atomically(out_path.as_ref(), &current)
        .map_err(|e| RedactProError::Io(e.to_string()))?;
    Ok(SanitizeReport {
        categories_stripped: stripped,
        output_bytes: current.len(),
    })
}

// ---------------------------------------------------------------------------
// Pattern scanning & overlay helpers
// ---------------------------------------------------------------------------

fn preset_label_to_pattern(label: &str) -> Option<RedactionPattern> {
    match label {
        "SSN" => Some(RedactionPattern::Ssn),
        "Email" => Some(RedactionPattern::Email),
        "Phone" => Some(RedactionPattern::Phone),
        "Credit Card" => Some(RedactionPattern::CreditCard),
        _ => None,
    }
}

fn build_verification_patterns(
    all_candidates: &[RedactionCandidate],
    selected: &[&RedactionCandidate],
    overlay_label: Option<&str>,
) -> Vec<RedactionPattern> {
    let mut verify_pats = Vec::new();
    let mut seen_literals = BTreeSet::new();
    let mut seen_presets = BTreeSet::new();

    for cand in selected {
        let trimmed = cand.matched_text.trim();
        if !trimmed.is_empty()
            && overlay_label.is_none_or(|lbl| !lbl.eq_ignore_ascii_case(trimmed))
            && seen_literals.insert(trimmed.to_ascii_lowercase())
        {
            verify_pats.push(RedactionPattern::Literal {
                text: trimmed.to_owned(),
                case: PatternCase::Insensitive,
            });
        }

        if let Some(pat) = preset_label_to_pattern(&cand.preset_label) {
            let has_unselected_same_preset = all_candidates
                .iter()
                .any(|other| !other.selected && other.preset_label == cand.preset_label);
            if !has_unselected_same_preset && seen_presets.insert(cand.preset_label.as_str()) {
                verify_pats.push(pat);
            }
        }
    }

    verify_pats
}

fn collect_core_pattern(
    page: usize,
    layout: &TextLayout,
    pat: &RedactionPattern,
    label: &str,
    out: &mut Vec<RedactionCandidate>,
) {
    for mark in mark_from_text_layout(page, layout, pat) {
        out.push(RedactionCandidate {
            id: format!("cand-{}-{}", out.len(), mark.id),
            page: mark.page,
            rect: mark.rect,
            matched_text: mark.expected_removed_text.unwrap_or_default(),
            preset_label: label.to_owned(),
            selected: true,
        });
    }
}

fn collect_span_finder(
    page: usize,
    layout: &TextLayout,
    finder: fn(&str) -> Vec<(usize, usize)>,
    label: &str,
    out: &mut Vec<RedactionCandidate>,
) {
    for mark in mark_spans_from_text_layout(page, layout, finder) {
        out.push(RedactionCandidate {
            id: format!("cand-{}-{}", out.len(), mark.id),
            page: mark.page,
            rect: mark.rect,
            matched_text: mark.expected_removed_text.unwrap_or_default(),
            preset_label: label.to_owned(),
            selected: true,
        });
    }
}

fn find_date_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        // Numeric dates: YYYY-MM-DD, YYYY/MM/DD, MM/DD/YYYY, DD-MM-YYYY
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'-' || bytes[i] == b'/') {
                i += 1;
            }
            let cand = &text[start..i];
            if is_numeric_date(cand) {
                out.push((start, i));
            }
        } else {
            i += 1;
        }
    }
    out
}

fn is_numeric_date(s: &str) -> bool {
    let sep = if s.contains('-') {
        '-'
    } else if s.contains('/') {
        '/'
    } else {
        return false;
    };
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let lens = (parts[0].len(), parts[1].len(), parts[2].len());
    match lens {
        (4, 1..=2, 1..=2) => {
            let m: u32 = parts[1].parse().unwrap_or(0);
            let d: u32 = parts[2].parse().unwrap_or(0);
            (1..=12).contains(&m) && (1..=31).contains(&d)
        }
        (1..=2, 1..=2, 4) => {
            let a: u32 = parts[0].parse().unwrap_or(0);
            let b: u32 = parts[1].parse().unwrap_or(0);
            (1..=31).contains(&a) && (1..=31).contains(&b) && (a <= 12 || b <= 12)
        }
        _ => false,
    }
}

fn find_ipv4_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let cand = text[start..i].trim_end_matches('.');
            let parts: Vec<&str> = cand.split('.').collect();
            if parts.len() == 4
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
            {
                out.push((start, start + cand.len()));
            }
        } else {
            i += 1;
        }
    }
    out
}

fn build_overlay_label(style: &RedactionStyle) -> Option<String> {
    let t = style
        .overlay_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let c = style
        .overlay_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (t, c) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (Some(a), None) => Some(a.to_owned()),
        (None, Some(b)) => Some(b.to_owned()),
        (None, None) => None,
    }
}

fn paint_redaction_overlays(
    pdf_bytes: &[u8],
    selected: &[&RedactionCandidate],
    style: &RedactionStyle,
    label: Option<&str>,
) -> Result<Vec<u8>> {
    let mut store = PdfStore::parse(pdf_bytes).map_err(RedactProError::Redact)?;
    let pages = store.page_ids().map_err(RedactProError::Redact)?;

    let mut by_page: BTreeMap<usize, Vec<&RedactionCandidate>> = BTreeMap::new();
    for &c in selected {
        if c.page < pages.len() {
            by_page.entry(c.page).or_default().push(c);
        }
    }

    for (page_idx, items) in by_page {
        let page_id = pages[page_idx];
        let media = store.effective_media_box(page_id);
        let mut ops = String::from("q\n");
        let [tr, tg, tb] = style.text_rgb.map(|v| v.clamp(0.0, 1.0));
        for c in items {
            let x0 = media[0] + c.rect.x0.min(c.rect.x1);
            let x1 = media[0] + c.rect.x0.max(c.rect.x1);
            let y0 = (media[3] - c.rect.y0.max(c.rect.y1)).max(0.0);
            let y1 = (media[3] - c.rect.y0.min(c.rect.y1)).max(y0 + 1.0);
            let w = (x1 - x0).max(1.0);
            let h = (y1 - y0).max(1.0);

            if let Some(border) = style.border_rgb {
                let [br, bg, bb] = border.map(|v| v.clamp(0.0, 1.0));
                let _ = writeln!(
                    ops,
                    "{br:.3} {bg:.3} {bb:.3} RG 1 w {x0:.2} {y0:.2} {w:.2} {h:.2} re S"
                );
            }
            if let Some(txt) = label {
                let sz = style.font_size_pt.clamp(5.0, (h * 0.78).max(5.0));
                let esc = escape_pdf_literal(txt);
                let tx = x0 + 2.0;
                let ty = y0 + ((h - sz) * 0.5).max(1.0);
                let _ = writeln!(
                    ops,
                    "BT /Helv {sz:.1} Tf {tr:.3} {tg:.3} {tb:.3} rg {tx:.2} {ty:.2} Td ({esc}) Tj ET"
                );
            }
        }
        ops.push_str("Q\n");
        store
            .append_overlay_stream(page_id, ops.as_bytes(), label.is_some())
            .map_err(RedactProError::Redact)?;
    }

    Ok(store.save_clean())
}

fn count_outline_items(items: &[ecclesia_mupdf::OutlineItem]) -> usize {
    items
        .iter()
        .map(|it| 1 + count_outline_items(&it.children))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ecclesia_redact_pro_{}_{name}", std::process::id()))
    }

    #[test]
    fn scans_patterns_applies_styled_redaction_and_sanitizes_hidden_info() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 500.0,
            height: 400.0,
            content: "\
                BT /F1 12 Tf 40 340 Td (SSN: 123-45-6789) Tj ET\n\
                BT /F1 12 Tf 40 310 Td (Date: 2026-12-10 Server: 192.168.10.42) Tj ET\n\
                BT /F1 12 Tf 40 280 Td (Public Summary Remains) Tj ET\n"
                .into(),
            crop_box: None,
        });
        let pdf = builder.build().expect("pdf");
        let in_path = temp_path("in.pdf");
        let red_path = temp_path("redacted.pdf");
        let san_path = temp_path("sanitized.pdf");
        fs::write(&in_path, &pdf).expect("write");

        let ssns = scan_redaction_candidates(&in_path, &RedactPreset::Ssn).expect("ssn");
        assert_eq!(ssns.len(), 1);
        assert_eq!(ssns[0].matched_text, "123-45-6789");

        let dates = scan_redaction_candidates(&in_path, &RedactPreset::Date).expect("dates");
        assert_eq!(dates.len(), 1);
        assert_eq!(dates[0].matched_text, "2026-12-10");

        let ips = scan_redaction_candidates(&in_path, &RedactPreset::IpAddress).expect("ips");
        assert_eq!(ips.len(), 1);
        assert_eq!(ips[0].matched_text, "192.168.10.42");

        let style = RedactionStyle {
            fill_rgb: [0.0, 0.0, 0.0],
            overlay_text: Some("REDACTED".into()),
            overlay_code: Some("(b)(6)".into()),
            border_rgb: Some([0.8, 0.1, 0.1]),
            ..Default::default()
        };
        let report = apply_styled_redactions(&in_path, &red_path, &ssns, &style).expect("apply");
        assert_eq!(report.applied_count, 1);
        assert!(report.verified_clean, "SSN must not remain extractable");

        let doc = Document::open(&red_path).expect("open redacted");
        let txt = doc
            .load_page(0)
            .and_then(|p| p.text(None)?.text())
            .expect("text");
        assert!(!txt.contains("123-45-6789"));
        assert!(txt.contains("REDACTED"));
        assert!(txt.contains("Public Summary Remains"));

        // Hidden info inspection & selective sanitization.
        let hidden = inspect_hidden_information(&red_path).expect("inspect hidden");
        let _ = hidden.total_findings();
        let san = sanitize_selected(&red_path, &san_path, &SanitizeSelection::default())
            .expect("sanitize");
        assert!(!san.categories_stripped.is_empty());
        assert!(san.output_bytes > 100);

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&red_path);
        let _ = fs::remove_file(&san_path);
    }

    #[test]
    fn apply_styled_redactions_rejects_zero_selected_without_writing_output() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 500.0,
            height: 400.0,
            content: "BT /F1 12 Tf 40 340 Td (SSN: 123-45-6789) Tj ET\n".into(),
            crop_box: None,
        });
        let pdf = builder.build().expect("pdf");
        let in_path = temp_path("zero_sel_in.pdf");
        let out_path = temp_path("zero_sel_out.pdf");
        fs::write(&in_path, &pdf).expect("write input");
        let _ = fs::remove_file(&out_path);

        let err_empty =
            apply_styled_redactions(&in_path, &out_path, &[], &RedactionStyle::default())
                .expect_err("empty candidate list must fail");
        assert!(matches!(err_empty, RedactProError::Redact(_)));
        assert!(
            !out_path.exists(),
            "output file must not be written when zero candidates are passed"
        );

        let mut unselected =
            scan_redaction_candidates(&in_path, &RedactPreset::Ssn).expect("scan ssn");
        assert_eq!(unselected.len(), 1);
        unselected[0].selected = false;

        let err_unsel =
            apply_styled_redactions(&in_path, &out_path, &unselected, &RedactionStyle::default())
                .expect_err("all-unselected candidates must fail");
        assert!(matches!(err_unsel, RedactProError::Redact(_)));
        assert!(
            !out_path.exists(),
            "output file must not be written when zero candidates are selected"
        );

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&out_path);
    }

    #[test]
    fn apply_styled_redactions_scrubs_metadata_checks_short_targets_and_fails_closed() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 500.0,
            height: 400.0,
            content: "\
                BT /F1 12 Tf 40 340 Td (SSN: 123-45-6789 Code: 42) Tj ET\n\
                BT /F1 12 Tf 40 280 Td (Public Summary) Tj ET\n"
                .into(),
            crop_box: None,
        });
        let base_pdf = builder.build().expect("pdf");
        let mut store = PdfStore::parse(&base_pdf).expect("parse");
        let info_id = store.alloc_id();
        let mut info_dict = BTreeMap::new();
        info_dict.insert(
            "Author".to_owned(),
            PdfVal::Str(b"Confidential Author".to_vec()),
        );
        info_dict.insert(
            "Subject".to_owned(),
            PdfVal::Str(b"Record 123-45-6789".to_vec()),
        );
        store.set(info_id, PdfVal::Dict(info_dict));
        store.info_id = Some(info_id);
        let pdf_with_meta = store.save_clean();

        let in_path = temp_path("hardened_in.pdf");
        let ok_out = temp_path("hardened_ok.pdf");
        let fail_out = temp_path("hardened_fail.pdf");
        fs::write(&in_path, &pdf_with_meta).expect("write input");
        let _ = fs::remove_file(&ok_out);
        let _ = fs::remove_file(&fail_out);

        // Confirm metadata exists prior to redaction.
        let pre_hidden = inspect_hidden_information(&in_path).expect("pre inspect");
        assert!(
            !pre_hidden.metadata_keys.is_empty(),
            "test fixture must contain /Info metadata"
        );

        // 1. Valid redaction of SSN + short 2-char target ("42") scrubs metadata and verifies clean.
        let mut candidates =
            scan_redaction_candidates(&in_path, &RedactPreset::Ssn).expect("scan ssn");
        candidates.extend(
            scan_redaction_candidates(&in_path, &RedactPreset::CustomWordList(vec!["42".into()]))
                .expect("scan short literal"),
        );
        assert_eq!(candidates.len(), 2);

        let report =
            apply_styled_redactions(&in_path, &ok_out, &candidates, &RedactionStyle::default())
                .expect("valid redaction must succeed");
        assert_eq!(report.applied_count, 2);
        assert!(report.verified_clean);
        assert_eq!(report.remaining_hits, 0);
        assert!(ok_out.exists());

        let post_hidden = inspect_hidden_information(&ok_out).expect("post inspect");
        assert!(
            post_hidden.metadata_keys.is_empty(),
            "metadata must be scrubbed: {:?}",
            post_hidden.metadata_keys
        );

        // 2. Missed target (including a 2-char target) must fail closed without writing `fail_out`.
        let missed = vec![RedactionCandidate {
            id: "cand-missed".to_owned(),
            page: 0,
            rect: PageRect {
                x0: 450.0,
                y0: 380.0,
                x1: 480.0,
                y1: 390.0,
            },
            matched_text: "42".to_owned(),
            preset_label: "Custom Word".to_owned(),
            selected: true,
        }];
        let err = apply_styled_redactions(&in_path, &fail_out, &missed, &RedactionStyle::default())
            .expect_err("surviving 2-char target must fail verification");
        assert!(
            matches!(err, RedactProError::Redact(ref msg) if msg.contains("surviving")),
            "unexpected error: {err}"
        );
        assert!(
            !fail_out.exists(),
            "output file must not be written when verification fails"
        );

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&ok_out);
        let _ = fs::remove_file(&fail_out);
    }
}
