//! Links Editor (Tool 6), Attachments Manager (Tool 12), and Article Threads (Tool 13)
//! implemented via ISO 32000 object-graph mutations and MuPDF text geometry.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use ecclesia_mupdf::{Document, Matrix, PageRect};

use crate::page_ops::pdf_doc::{
    ParsedPdf, PdfDocError, PdfVal, decode_stream_data, read_file_bytes, rect_val, rewrite_clean,
    write_file_atomically,
};
use crate::portfolio::{
    alloc_embedded_file_objects, extract_embedded_record_bytes, infer_mime_type,
    read_catalog_embedded_files, write_catalog_embedded_files,
};

/// Convenience result alias for pro PDF structural tools.
pub type Result<T> = std::result::Result<T, PdfDocError>;

// ---------------------------------------------------------------------------
// Tool 6: Links Editor & Auto-Detect URLs
// ---------------------------------------------------------------------------

/// Destination of a PDF `/Link` annotation.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum LinkTarget {
    /// External URI (`https://...`, `mailto:...`, etc.).
    Uri(String),
    /// Internal jump to a zero-based page index and optional PDF y-coordinate.
    InternalPage {
        /// Zero-based destination page index.
        page: usize,
        /// Optional top y-coordinate in PDF user-space points.
        y_pt: Option<f32>,
    },
    /// Launch or remote GoToR link targeting an external file path.
    ExternalFile {
        /// File specification path.
        path: String,
        /// Optional zero-based page index in the target PDF (`GoToR`).
        page: Option<usize>,
    },
}

/// Metadata describing one `/Link` annotation on a PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLinkInfo {
    /// Zero-based index among `/Link` annotations on `page`.
    pub index: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Clickable bounding box `[x0, y0, x1, y1]` in PDF user-space points.
    pub rect: [f32; 4],
    /// Parsed link destination.
    pub target: LinkTarget,
}

fn build_page_id_map(pages: &[u32]) -> HashMap<u32, usize> {
    pages
        .iter()
        .enumerate()
        .map(|(idx, &pid)| (pid, idx))
        .collect()
}

fn parse_link_target(
    doc: &ParsedPdf,
    annot: &BTreeMap<String, PdfVal>,
    page_ids: &HashMap<u32, usize>,
) -> Option<LinkTarget> {
    if let Some(action) = annot
        .get("A")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
    {
        match action.get("S").and_then(PdfVal::as_name) {
            Some("URI") => {
                let uri = action
                    .get("URI")
                    .and_then(|v| doc.resolve_val(v))
                    .and_then(|v| v.as_text_string())?;
                return Some(LinkTarget::Uri(uri));
            }
            Some("GoTo") => {
                if let Some(dest) = action.get("D").and_then(|v| doc.resolve_val(v)) {
                    return parse_dest_target(doc, &dest, page_ids);
                }
            }
            Some("GoToR") => {
                let path = extract_filespec_name(doc, action.get("F")?)?;
                let page = action
                    .get("D")
                    .and_then(|v| doc.resolve_val(v))
                    .and_then(|d| match d {
                        PdfVal::Array(arr) => arr
                            .first()
                            .and_then(PdfVal::as_i64)
                            .and_then(|n| usize::try_from(n).ok()),
                        _ => None,
                    });
                return Some(LinkTarget::ExternalFile { path, page });
            }
            Some("Launch") => {
                let path = extract_filespec_name(doc, action.get("F")?)?;
                return Some(LinkTarget::ExternalFile { path, page: None });
            }
            _ => {}
        }
    }
    if let Some(dest) = annot.get("Dest").and_then(|v| doc.resolve_val(v)) {
        return parse_dest_target(doc, &dest, page_ids);
    }
    None
}

fn extract_filespec_name(doc: &ParsedPdf, val: &PdfVal) -> Option<String> {
    let resolved = doc.resolve_val(val)?;
    if let Some(s) = resolved.as_text_string() {
        return Some(s);
    }
    let dict = resolved.as_dict()?;
    dict.get("UF")
        .or_else(|| dict.get("F"))
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_text_string())
}

fn parse_dest_target(
    doc: &ParsedPdf,
    dest: &PdfVal,
    page_ids: &HashMap<u32, usize>,
) -> Option<LinkTarget> {
    let PdfVal::Array(arr) = dest else {
        return None;
    };
    let first = arr.first()?;
    let page = match first {
        PdfVal::Ref(id, _) => *page_ids.get(id)?,
        PdfVal::Int(n) => usize::try_from(*n).ok()?,
        _ => return None,
    };
    let y_pt = match arr.get(1).and_then(PdfVal::as_name) {
        Some("XYZ") => arr
            .get(3)
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_f32()),
        Some("FitH" | "FitBH") => arr
            .get(2)
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_f32()),
        _ => None,
    };
    Some(LinkTarget::InternalPage { page, y_pt })
}

fn build_link_annot_dict(
    page_id: u32,
    pages: &[u32],
    rect: [f32; 4],
    target: &LinkTarget,
) -> Result<BTreeMap<String, PdfVal>> {
    if rect[2] <= rect[0] || rect[3] <= rect[1] {
        return Err(PdfDocError::InvalidOperation(
            "link rect must have positive width and height".into(),
        ));
    }
    let mut annot = BTreeMap::new();
    annot.insert("Type".into(), PdfVal::Name("Annot".into()));
    annot.insert("Subtype".into(), PdfVal::Name("Link".into()));
    annot.insert("Rect".into(), rect_val(rect));
    annot.insert("P".into(), PdfVal::Ref(page_id, 0));
    annot.insert(
        "Border".into(),
        PdfVal::Array(vec![PdfVal::Int(0), PdfVal::Int(0), PdfVal::Int(0)]),
    );
    annot.insert("H".into(), PdfVal::Name("I".into()));

    let mut action = BTreeMap::new();
    action.insert("Type".into(), PdfVal::Name("Action".into()));
    match target {
        LinkTarget::Uri(uri) => {
            if uri.trim().is_empty() {
                return Err(PdfDocError::InvalidOperation(
                    "URI link target must not be empty".into(),
                ));
            }
            action.insert("S".into(), PdfVal::Name("URI".into()));
            action.insert("URI".into(), PdfVal::Str(uri.trim().as_bytes().to_vec()));
        }
        LinkTarget::InternalPage { page, y_pt } => {
            let &dest_pid = pages.get(*page).ok_or_else(|| {
                PdfDocError::OutOfRange(format!(
                    "target page {page} out of range (count {})",
                    pages.len()
                ))
            })?;
            action.insert("S".into(), PdfVal::Name("GoTo".into()));
            let dest = if let Some(y) = y_pt {
                PdfVal::Array(vec![
                    PdfVal::Ref(dest_pid, 0),
                    PdfVal::Name("XYZ".into()),
                    PdfVal::Null,
                    PdfVal::Real(f64::from(*y)),
                    PdfVal::Null,
                ])
            } else {
                PdfVal::Array(vec![PdfVal::Ref(dest_pid, 0), PdfVal::Name("Fit".into())])
            };
            action.insert("D".into(), dest);
        }
        LinkTarget::ExternalFile { path, page } => {
            if path.trim().is_empty() {
                return Err(PdfDocError::InvalidOperation(
                    "external file path must not be empty".into(),
                ));
            }
            let mut fspec = BTreeMap::new();
            fspec.insert("Type".into(), PdfVal::Name("Filespec".into()));
            fspec.insert("F".into(), PdfVal::Str(path.trim().as_bytes().to_vec()));
            fspec.insert("UF".into(), PdfVal::Str(path.trim().as_bytes().to_vec()));
            action.insert("F".into(), PdfVal::Dict(fspec));
            if let Some(p) = page {
                action.insert("S".into(), PdfVal::Name("GoToR".into()));
                action.insert(
                    "D".into(),
                    PdfVal::Array(vec![PdfVal::Int(*p as i64), PdfVal::Name("Fit".into())]),
                );
            } else {
                action.insert("S".into(), PdfVal::Name("Launch".into()));
            }
        }
    }
    annot.insert("A".into(), PdfVal::Dict(action));
    Ok(annot)
}

/// Lists all `/Link` annotations on zero-based `page` of `pdf_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_path` cannot be read/parsed or `page` is out of range.
pub fn list_page_links(pdf_path: &Path, page: usize) -> Result<Vec<PdfLinkInfo>> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    let &pid = pages.get(page).ok_or_else(|| {
        PdfDocError::OutOfRange(format!("page {page} out of range (count {})", pages.len()))
    })?;
    let page_map = build_page_id_map(&pages);
    let Some(pdict) = doc.get_dict(pid) else {
        return Ok(Vec::new());
    };
    let Some(PdfVal::Array(annots)) = pdict.get("Annots").and_then(|v| doc.resolve_val(v)) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    let mut link_idx = 0usize;
    for item in annots {
        let Some(adict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) else {
            continue;
        };
        if adict.get("Subtype").and_then(PdfVal::as_name) != Some("Link") {
            continue;
        }
        let rect = adict
            .get("Rect")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_rect())
            .unwrap_or([0.0, 0.0, 0.0, 0.0]);
        let target = parse_link_target(&doc, &adict, &page_map)
            .unwrap_or_else(|| LinkTarget::Uri(String::new()));
        out.push(PdfLinkInfo {
            index: link_idx,
            page,
            rect,
            target,
        });
        link_idx += 1;
    }
    Ok(out)
}

/// Appends a clickable `/Link` annotation on zero-based `page` and writes the updated PDF
/// atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `page` is out of bounds, `rect` is degenerate, or I/O fails.
pub fn add_link_annotation(
    pdf_path: &Path,
    page: usize,
    rect: [f32; 4],
    target: &LinkTarget,
    out_path: &Path,
) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    let &pid = pages.get(page).ok_or_else(|| {
        PdfDocError::OutOfRange(format!("page {page} out of range (count {})", pages.len()))
    })?;

    let annot_dict = build_link_annot_dict(pid, &pages, rect, target)?;
    let annot_id = doc.next_obj_id();

    let mut extra = BTreeMap::new();
    extra.insert(annot_id, PdfVal::Dict(annot_dict));

    let mut pdict = doc
        .get_dict(pid)
        .ok_or_else(|| PdfDocError::InvalidPdf("page dict missing".into()))?;
    let mut annots = pdict
        .get("Annots")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| match v {
            PdfVal::Array(a) => Some(a),
            _ => None,
        })
        .unwrap_or_default();
    annots.push(PdfVal::Ref(annot_id, 0));
    pdict.insert("Annots".into(), PdfVal::Array(annots));

    let mut overrides = BTreeMap::new();
    overrides.insert(pid, PdfVal::Dict(pdict));
    let updated = rewrite_clean(&doc, &overrides, &extra, &BTreeSet::new());
    write_file_atomically(out_path, &updated)
}

/// Deletes the `link_index`-th `/Link` annotation on zero-based `page` and writes the updated PDF
/// atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `page` or `link_index` is out of range or I/O fails.
pub fn delete_link_annotation(
    pdf_path: &Path,
    page: usize,
    link_index: usize,
    out_path: &Path,
) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    let &pid = pages.get(page).ok_or_else(|| {
        PdfDocError::OutOfRange(format!("page {page} out of range (count {})", pages.len()))
    })?;

    let mut pdict = doc
        .get_dict(pid)
        .ok_or_else(|| PdfDocError::InvalidPdf("page dict missing".into()))?;
    let annots = pdict
        .get("Annots")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| match v {
            PdfVal::Array(a) => Some(a),
            _ => None,
        })
        .unwrap_or_default();

    let mut kept = Vec::with_capacity(annots.len());
    let mut seen_links = 0usize;
    let mut removed = false;
    for item in annots {
        let is_link = doc
            .resolve_val(&item)
            .and_then(|v| v.as_dict().cloned())
            .is_some_and(|d| d.get("Subtype").and_then(PdfVal::as_name) == Some("Link"));
        if is_link {
            if seen_links == link_index {
                removed = true;
                seen_links += 1;
                continue;
            }
            seen_links += 1;
        }
        kept.push(item);
    }
    if !removed {
        return Err(PdfDocError::OutOfRange(format!(
            "link index {link_index} out of range on page {page} (count {seen_links})"
        )));
    }

    if kept.is_empty() {
        pdict.remove("Annots");
    } else {
        pdict.insert("Annots".into(), PdfVal::Array(kept));
    }
    let mut overrides = BTreeMap::new();
    overrides.insert(pid, PdfVal::Dict(pdict));
    let updated = rewrite_clean(&doc, &overrides, &BTreeMap::new(), &BTreeSet::new());
    write_file_atomically(out_path, &updated)
}

fn page_rect_to_pdf_rect(rect: PageRect, page_ctm: Matrix) -> [f32; 4] {
    let det = page_ctm.a * page_ctm.d - page_ctm.b * page_ctm.c;
    if det.abs() < 1e-6 {
        return [rect.x0, rect.y0, rect.x1, rect.y1];
    }
    let inv = |x: f32, y: f32| -> (f32, f32) {
        let dx = x - page_ctm.e;
        let dy = y - page_ctm.f;
        (
            (page_ctm.d * dx - page_ctm.c * dy) / det,
            (-page_ctm.b * dx + page_ctm.a * dy) / det,
        )
    };
    let corners = [
        inv(rect.x0, rect.y0),
        inv(rect.x1, rect.y0),
        inv(rect.x0, rect.y1),
        inv(rect.x1, rect.y1),
    ];
    let mut x0 = f32::MAX;
    let mut y0 = f32::MAX;
    let mut x1 = f32::MIN;
    let mut y1 = f32::MIN;
    for (px, py) in corners {
        x0 = x0.min(px);
        y0 = y0.min(py);
        x1 = x1.max(px);
        y1 = y1.max(py);
    }
    [x0, y0, x1, y1]
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

fn detect_url_spans(line: &str) -> Vec<(usize, usize, String)> {
    let mut matches = Vec::new();
    let bytes = line.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            break;
        }
        let token = &line[start..pos];
        let trimmed_start_delta = token
            .find(|c: char| !matches!(c, '(' | '[' | '{' | '<' | '"' | '\''))
            .unwrap_or(token.len());
        let after_lead = &token[trimmed_start_delta..];
        let trimmed = after_lead
            .trim_end_matches(['.', ',', ';', ':', ')', ']', '}', '>', '"', '\'', '!', '?']);
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let uri = if lower.starts_with("https://") || lower.starts_with("http://") {
            if trimmed.len() > 10 {
                Some(trimmed.to_owned())
            } else {
                None
            }
        } else if lower.starts_with("www.") && trimmed.contains('.') && trimmed.len() > 7 {
            Some(format!("https://{trimmed}"))
        } else if lower.starts_with("mailto:") && trimmed.contains('@') && trimmed.len() > 10 {
            Some(trimmed.to_owned())
        } else if !lower.contains("://")
            && let Some((local, domain)) = trimmed.split_once('@')
            && !local.is_empty()
            && domain.contains('.')
            && domain.len() >= 4
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
            && domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            Some(format!("mailto:{trimmed}"))
        } else {
            None
        };

        if let Some(uri_str) = uri {
            let s_byte = start + trimmed_start_delta;
            let e_byte = s_byte + trimmed.len();
            let s_char = line[..s_byte].chars().count();
            let e_char = line[..e_byte].chars().count();
            matches.push((s_char, e_char, uri_str));
        }
    }
    matches
}

/// Scans every page of `pdf_path` for `https://`, `http://`, `www.`, `mailto:`, and bare email
/// addresses, writes clickable `/Link` annotations for any unlinked occurrences, and saves
/// atomically to `out_path`. Returns the number of newly created link annotations.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, parsing, scanning, or writing fails.
pub fn auto_detect_url_links(pdf_path: &Path, out_path: &Path) -> Result<usize> {
    let bytes = read_file_bytes(pdf_path)?;
    let parsed = ParsedPdf::parse(&bytes)?;
    let pages = parsed.page_objects()?;
    let mupdf_doc = Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;

    let mut next_id = parsed.next_obj_id();
    let mut overrides = BTreeMap::new();
    let mut extra = BTreeMap::new();
    let mut created_total = 0usize;

    for (page_idx, &pid) in pages.iter().enumerate() {
        let Some(mut pdict) = parsed.get_dict(pid) else {
            continue;
        };
        let mut annots = pdict
            .get("Annots")
            .and_then(|v| parsed.resolve_val(v))
            .and_then(|v| match v {
                PdfVal::Array(a) => Some(a),
                _ => None,
            })
            .unwrap_or_default();

        let mut existing_link_rects: Vec<[f32; 4]> = Vec::new();
        for item in &annots {
            if let Some(adict) = parsed.resolve_val(item).and_then(|v| v.as_dict().cloned())
                && adict.get("Subtype").and_then(PdfVal::as_name) == Some("Link")
                && let Some(r) = adict
                    .get("Rect")
                    .and_then(|v| parsed.resolve_val(v))
                    .and_then(|v| v.as_rect())
            {
                existing_link_rects.push(r);
            }
        }

        let mu_page = mupdf_doc
            .load_page(page_idx)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let layout = mu_page
            .text(None)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?
            .layout();
        let page_ctm = mupdf_doc
            .page_transform(page_idx)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;

        let mut page_added = 0usize;
        for line in &layout.lines {
            let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
            if chars.is_empty() {
                continue;
            }
            let line_str: String = chars.iter().map(|c| c.c).collect();
            for (c_start, c_end, uri) in detect_url_spans(&line_str) {
                let slice = chars.get(c_start..c_end).unwrap_or(&[]);
                if slice.is_empty() {
                    continue;
                }
                let mut x0 = f32::MAX;
                let mut y0 = f32::MAX;
                let mut x1 = f32::MIN;
                let mut y1 = f32::MIN;
                for ch in slice {
                    let q = ch.quad;
                    for pt in [q.ul, q.ur, q.ll, q.lr] {
                        x0 = x0.min(pt.x);
                        y0 = y0.min(pt.y);
                        x1 = x1.max(pt.x);
                        y1 = y1.max(pt.y);
                    }
                }
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let pdf_rect = page_rect_to_pdf_rect(PageRect { x0, y0, x1, y1 }, page_ctm);
                if pdf_rect[2] <= pdf_rect[0] || pdf_rect[3] <= pdf_rect[1] {
                    continue;
                }
                if existing_link_rects
                    .iter()
                    .any(|&ex| rects_overlap(ex, pdf_rect))
                {
                    continue;
                }
                let annot_dict =
                    build_link_annot_dict(pid, &pages, pdf_rect, &LinkTarget::Uri(uri))?;
                let aid = next_id;
                next_id += 1;
                extra.insert(aid, PdfVal::Dict(annot_dict));
                annots.push(PdfVal::Ref(aid, 0));
                existing_link_rects.push(pdf_rect);
                page_added += 1;
            }
        }
        if page_added > 0 {
            pdict.insert("Annots".into(), PdfVal::Array(annots));
            overrides.insert(pid, PdfVal::Dict(pdict));
            created_total += page_added;
        }
    }

    let final_bytes = if created_total > 0 {
        rewrite_clean(&parsed, &overrides, &extra, &BTreeSet::new())
    } else {
        bytes
    };
    write_file_atomically(out_path, &final_bytes)?;
    Ok(created_total)
}

// ---------------------------------------------------------------------------
// Tool 12: Attachments Manager
// ---------------------------------------------------------------------------

/// Metadata for one embedded document attachment or page `/FileAttachment` annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentEntry {
    /// Embedded file name.
    pub name: String,
    /// Optional human-readable description.
    pub description: String,
    /// Uncompressed file payload size in bytes.
    pub size_bytes: usize,
    /// Optional MIME media type.
    pub mime_type: Option<String>,
    /// Zero-based page index for a `/FileAttachment` annotation, or `None` for document-level
    /// `/EmbeddedFiles`.
    pub page: Option<usize>,
}

/// Lists all document-level (`/EmbeddedFiles`) and page-level (`/FileAttachment`) attachments in
/// `pdf_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_path` cannot be read or parsed.
pub fn list_attachments(pdf_path: &Path) -> Result<Vec<AttachmentEntry>> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let mut entries: Vec<AttachmentEntry> = read_catalog_embedded_files(&doc)
        .into_iter()
        .map(|r| AttachmentEntry {
            name: r.name,
            description: r.description,
            size_bytes: r.size_bytes,
            mime_type: r.mime_type,
            page: None,
        })
        .collect();

    // Also include page-level /FileAttachment annotations.
    let pages = doc.page_objects()?;
    for (page_idx, pid) in pages.into_iter().enumerate() {
        let Some(pdict) = doc.get_dict(pid) else {
            continue;
        };
        let Some(PdfVal::Array(annots)) = pdict.get("Annots").and_then(|v| doc.resolve_val(v))
        else {
            continue;
        };
        for item in annots {
            let Some(adict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) else {
                continue;
            };
            if adict.get("Subtype").and_then(PdfVal::as_name) != Some("FileAttachment") {
                continue;
            }
            let Some(fs_dict) = adict
                .get("FS")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_dict().cloned())
            else {
                continue;
            };
            let name = fs_dict
                .get("UF")
                .or_else(|| fs_dict.get("F"))
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_text_string())
                .unwrap_or_else(|| format!("page{}-attachment.bin", page_idx + 1));
            let description = fs_dict
                .get("Desc")
                .or_else(|| adict.get("Contents"))
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_text_string())
                .unwrap_or_default();
            let mut size_bytes = 0usize;
            let mut mime_type = None;
            if let Some(ef_dict) = fs_dict
                .get("EF")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_dict().cloned())
                && let Some(PdfVal::Stream { dict: sd, data }) = ef_dict
                    .get("UF")
                    .or_else(|| ef_dict.get("F"))
                    .and_then(|v| doc.resolve_val(v))
            {
                mime_type = sd
                    .get("Subtype")
                    .and_then(|v| doc.resolve_val(v))
                    .and_then(|v| v.as_name().map(str::to_owned));
                size_bytes = decode_stream_data(&sd, &data)
                    .map(|d| d.len())
                    .unwrap_or(data.len());
            }
            entries.push(AttachmentEntry {
                name,
                description,
                size_bytes,
                mime_type,
                page: Some(page_idx),
            });
        }
    }
    Ok(entries)
}

/// Attaches `file_path` to `pdf_path` under `/Names /EmbeddedFiles` with an optional
/// `description`, writing the updated PDF atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if either file cannot be read or the PDF cannot be updated.
pub fn add_attachment(
    pdf_path: &Path,
    file_path: &Path,
    description: &str,
    out_path: &Path,
) -> Result<()> {
    let pdf_bytes = read_file_bytes(pdf_path)?;
    let file_bytes = read_file_bytes(file_path)?;
    let name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PdfDocError::InvalidOperation("attachment path has no file name".into()))?
        .to_owned();
    let mime = infer_mime_type(file_path);

    let doc = ParsedPdf::parse(&pdf_bytes)?;
    let existing = read_catalog_embedded_files(&doc);
    let mut entries: Vec<(String, PdfVal)> = existing
        .into_iter()
        .filter(|r| r.name != name)
        .map(|r| (r.name, r.filespec_val))
        .collect();

    let mut next_id = doc.next_obj_id();
    let mut extra = BTreeMap::new();
    let spec_id = alloc_embedded_file_objects(
        &mut next_id,
        &mut extra,
        &name,
        description,
        &file_bytes,
        Some(mime),
    )?;
    entries.push((name, PdfVal::Ref(spec_id, 0)));

    let updated = write_catalog_embedded_files(&doc, entries, None, extra)?;
    write_file_atomically(out_path, &updated)
}

/// Extracts the attachment named `name` from `pdf_path` (searching both `/EmbeddedFiles` and page
/// `/FileAttachment` annotations) and writes its bytes atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed or no attachment matches `name`.
pub fn extract_attachment(pdf_path: &Path, name: &str, out_path: &Path) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let catalog_records = read_catalog_embedded_files(&doc);
    if let Some(rec) = catalog_records.iter().find(|r| r.name == name) {
        let data = extract_embedded_record_bytes(&doc, rec)?;
        return write_file_atomically(out_path, &data);
    }

    // Fallback: inspect page /FileAttachment annotations.
    for pid in doc.page_objects()? {
        let Some(pdict) = doc.get_dict(pid) else {
            continue;
        };
        let Some(PdfVal::Array(annots)) = pdict.get("Annots").and_then(|v| doc.resolve_val(v))
        else {
            continue;
        };
        for item in annots {
            let Some(adict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) else {
                continue;
            };
            if adict.get("Subtype").and_then(PdfVal::as_name) != Some("FileAttachment") {
                continue;
            }
            if let Some(fs_dict) = adict
                .get("FS")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_dict().cloned())
            {
                let fname = fs_dict
                    .get("UF")
                    .or_else(|| fs_dict.get("F"))
                    .and_then(|v| doc.resolve_val(v))
                    .and_then(|v| v.as_text_string())
                    .unwrap_or_default();
                if fname == name
                    && let Some(ef_dict) = fs_dict
                        .get("EF")
                        .and_then(|v| doc.resolve_val(v))
                        .and_then(|v| v.as_dict().cloned())
                    && let Some(PdfVal::Stream { dict: sd, data }) = ef_dict
                        .get("UF")
                        .or_else(|| ef_dict.get("F"))
                        .and_then(|v| doc.resolve_val(v))
                {
                    let decoded = decode_stream_data(&sd, &data)?;
                    return write_file_atomically(out_path, &decoded);
                }
            }
        }
    }

    Err(PdfDocError::OutOfRange(format!(
        "attachment `{name}` not found"
    )))
}

/// Removes the attachment named `name` from `pdf_path` (from `/EmbeddedFiles` and/or page
/// `/FileAttachment` annotations) and writes the updated PDF atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed or no attachment matches `name`.
pub fn remove_attachment(pdf_path: &Path, name: &str, out_path: &Path) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;

    let mut removed_any = false;
    let catalog_records = read_catalog_embedded_files(&doc);
    let kept_catalog: Vec<(String, PdfVal)> = catalog_records
        .into_iter()
        .filter(|r| {
            if r.name == name {
                removed_any = true;
                false
            } else {
                true
            }
        })
        .map(|r| (r.name, r.filespec_val))
        .collect();

    let mut overrides = BTreeMap::new();
    for pid in doc.page_objects()? {
        let Some(mut pdict) = doc.get_dict(pid) else {
            continue;
        };
        let Some(PdfVal::Array(annots)) = pdict.get("Annots").and_then(|v| doc.resolve_val(v))
        else {
            continue;
        };
        let mut kept_annots = Vec::with_capacity(annots.len());
        let mut page_changed = false;
        for item in annots {
            let matches_target = doc
                .resolve_val(&item)
                .and_then(|v| v.as_dict().cloned())
                .is_some_and(|adict| {
                    adict.get("Subtype").and_then(PdfVal::as_name) == Some("FileAttachment")
                        && adict
                            .get("FS")
                            .and_then(|v| doc.resolve_val(v))
                            .and_then(|v| v.as_dict().cloned())
                            .and_then(|fs| {
                                fs.get("UF")
                                    .or_else(|| fs.get("F"))
                                    .and_then(|v| doc.resolve_val(v))
                                    .and_then(|v| v.as_text_string())
                            })
                            .as_deref()
                            == Some(name)
                });
            if matches_target {
                page_changed = true;
                removed_any = true;
            } else {
                kept_annots.push(item);
            }
        }
        if page_changed {
            if kept_annots.is_empty() {
                pdict.remove("Annots");
            } else {
                pdict.insert("Annots".into(), PdfVal::Array(kept_annots));
            }
            overrides.insert(pid, PdfVal::Dict(pdict));
        }
    }

    if !removed_any {
        return Err(PdfDocError::OutOfRange(format!(
            "attachment `{name}` not found"
        )));
    }

    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog missing".into()))?;
    let mut names_dict = catalog
        .get("Names")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
        .unwrap_or_default();
    if kept_catalog.is_empty() {
        names_dict.remove("EmbeddedFiles");
    } else {
        let mut sorted = kept_catalog;
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let mut arr = Vec::with_capacity(sorted.len() * 2);
        for (k, v) in sorted {
            arr.push(PdfVal::Str(k.into_bytes()));
            arr.push(v);
        }
        let mut ef_tree = BTreeMap::new();
        ef_tree.insert("Names".into(), PdfVal::Array(arr));
        names_dict.insert("EmbeddedFiles".into(), PdfVal::Dict(ef_tree));
    }
    if names_dict.is_empty() {
        catalog.remove("Names");
    } else {
        catalog.insert("Names".into(), PdfVal::Dict(names_dict));
    }
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    let updated = rewrite_clean(&doc, &overrides, &BTreeMap::new(), &BTreeSet::new());
    write_file_atomically(out_path, &updated)
}

// ---------------------------------------------------------------------------
// Tool 13: Article Threads (/Threads + /Bead)
// ---------------------------------------------------------------------------

/// One reading-flow rectangle (bead) belonging to an [`ArticleThread`] (ISO 32000-1 §12.4.3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArticleBead {
    /// Zero-based page index where this bead resides.
    pub page: usize,
    /// Bounding rectangle `[x0, y0, x1, y1]` in PDF user-space points.
    pub rect: [f32; 4],
}

/// One PDF article thread with its metadata and ordered sequence of reading beads.
#[derive(Debug, Clone, PartialEq)]
pub struct ArticleThread {
    /// Zero-based index inside the document catalog `/Threads` array.
    pub index: usize,
    /// Article title (`/I /Title`).
    pub title: String,
    /// Article author (`/I /Author`).
    pub author: String,
    /// Article subject (`/I /Subject`).
    pub subject: String,
    /// Ordered beads following `/F` -> `/N` links.
    pub beads: Vec<ArticleBead>,
}

/// Lists all ISO 32000 `/Threads` article threads and their `/Bead` rectangles in `pdf_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_path` cannot be read or parsed.
pub fn list_article_threads(pdf_path: &Path) -> Result<Vec<ArticleThread>> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    let page_map = build_page_id_map(&pages);
    let Some(catalog) = doc.get_dict(doc.root_id) else {
        return Ok(Vec::new());
    };
    let Some(PdfVal::Array(threads_arr)) = catalog.get("Threads").and_then(|v| doc.resolve_val(v))
    else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(threads_arr.len());
    for (idx, t_val) in threads_arr.iter().enumerate() {
        let Some(t_dict) = doc.resolve_val(t_val).and_then(|v| v.as_dict().cloned()) else {
            continue;
        };
        let info = t_dict
            .get("I")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_dict().cloned())
            .unwrap_or_default();
        let read_info = |key: &str| {
            info.get(key)
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_text_string())
                .unwrap_or_default()
        };

        let mut beads = Vec::new();
        let mut visited: BTreeSet<u32> = BTreeSet::new();
        let mut cur_bead = t_dict.get("F").cloned();
        let mut guard = 0usize;
        while let Some(b_val) = cur_bead {
            guard += 1;
            if guard > 4096 {
                break;
            }
            if let Some(bid) = b_val.as_ref_id()
                && !visited.insert(bid)
            {
                break;
            }
            let Some(b_dict) = doc.resolve_val(&b_val).and_then(|v| v.as_dict().cloned()) else {
                break;
            };
            if let Some(pid) = b_dict.get("P").and_then(PdfVal::as_ref_id)
                && let Some(&page_idx) = page_map.get(&pid)
                && let Some(rect) = b_dict
                    .get("R")
                    .and_then(|v| doc.resolve_val(v))
                    .and_then(|v| v.as_rect())
            {
                beads.push(ArticleBead {
                    page: page_idx,
                    rect,
                });
            }
            cur_bead = b_dict.get("N").cloned();
            if cur_bead.as_ref().and_then(PdfVal::as_ref_id).is_none() {
                break;
            }
        }

        out.push(ArticleThread {
            index: idx,
            title: read_info("Title"),
            author: read_info("Author"),
            subject: read_info("Subject"),
            beads,
        });
    }
    Ok(out)
}

/// Appends a new ISO 32000 article thread (`/Thread` + circular doubly-linked `/Bead` objects)
/// to `pdf_path` and writes the updated PDF atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `beads` is empty, any bead references an out-of-range page or
/// degenerate rectangle, or I/O fails.
pub fn create_article_thread(
    pdf_path: &Path,
    title: &str,
    author: &str,
    subject: &str,
    beads: &[ArticleBead],
    out_path: &Path,
) -> Result<()> {
    if beads.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "create_article_thread requires at least one bead".into(),
        ));
    }
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    for b in beads {
        if b.page >= pages.len() {
            return Err(PdfDocError::OutOfRange(format!(
                "bead page {} out of range (count {})",
                b.page,
                pages.len()
            )));
        }
        if b.rect[2] <= b.rect[0] || b.rect[3] <= b.rect[1] {
            return Err(PdfDocError::InvalidOperation(
                "bead rect must have positive width and height".into(),
            ));
        }
    }

    let mut next_id = doc.next_obj_id();
    let thread_id = next_id;
    next_id += 1;
    let bead_ids: Vec<u32> = (0..beads.len())
        .map(|_| {
            let id = next_id;
            next_id += 1;
            id
        })
        .collect();

    let mut extra = BTreeMap::new();
    let mut page_new_beads: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let count = bead_ids.len();
    for (i, (bead, &bid)) in beads.iter().zip(bead_ids.iter()).enumerate() {
        let pid = pages[bead.page];
        let next_bid = bead_ids[(i + 1) % count];
        let prev_bid = bead_ids[(i + count - 1) % count];
        let mut bdict = BTreeMap::new();
        bdict.insert("Type".into(), PdfVal::Name("Bead".into()));
        bdict.insert("T".into(), PdfVal::Ref(thread_id, 0));
        bdict.insert("N".into(), PdfVal::Ref(next_bid, 0));
        bdict.insert("V".into(), PdfVal::Ref(prev_bid, 0));
        bdict.insert("P".into(), PdfVal::Ref(pid, 0));
        bdict.insert("R".into(), rect_val(bead.rect));
        extra.insert(bid, PdfVal::Dict(bdict));
        page_new_beads.entry(pid).or_default().push(bid);
    }

    let mut info = BTreeMap::new();
    if !title.is_empty() {
        info.insert("Title".into(), PdfVal::Str(title.as_bytes().to_vec()));
    }
    if !author.is_empty() {
        info.insert("Author".into(), PdfVal::Str(author.as_bytes().to_vec()));
    }
    if !subject.is_empty() {
        info.insert("Subject".into(), PdfVal::Str(subject.as_bytes().to_vec()));
    }

    let mut tdict = BTreeMap::new();
    tdict.insert("Type".into(), PdfVal::Name("Thread".into()));
    tdict.insert("F".into(), PdfVal::Ref(bead_ids[0], 0));
    if !info.is_empty() {
        tdict.insert("I".into(), PdfVal::Dict(info));
    }
    extra.insert(thread_id, PdfVal::Dict(tdict));

    let mut overrides = BTreeMap::new();
    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog missing".into()))?;
    let mut threads = catalog
        .get("Threads")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| match v {
            PdfVal::Array(a) => Some(a),
            _ => None,
        })
        .unwrap_or_default();
    threads.push(PdfVal::Ref(thread_id, 0));
    catalog.insert("Threads".into(), PdfVal::Array(threads));
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    // Register new beads on each page's `/B` array (ISO 32000-1 Table 30).
    for (pid, bids) in page_new_beads {
        if let Some(mut pdict) = doc.get_dict(pid) {
            let mut b_arr = pdict
                .get("B")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| match v {
                    PdfVal::Array(a) => Some(a),
                    _ => None,
                })
                .unwrap_or_default();
            for bid in bids {
                b_arr.push(PdfVal::Ref(bid, 0));
            }
            pdict.insert("B".into(), PdfVal::Array(b_arr));
            overrides.insert(pid, PdfVal::Dict(pdict));
        }
    }

    let updated = rewrite_clean(&doc, &overrides, &extra, &BTreeSet::new());
    write_file_atomically(out_path, &updated)
}

/// Deletes the `thread_index`-th article thread from `pdf_path` (removing its entry from Catalog
/// `/Threads` and pruning its bead references from pages' `/B` arrays) and writes atomically to
/// `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `thread_index` is out of range or I/O fails.
pub fn delete_article_thread(pdf_path: &Path, thread_index: usize, out_path: &Path) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog missing".into()))?;
    let mut threads = catalog
        .get("Threads")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| match v {
            PdfVal::Array(a) => Some(a),
            _ => None,
        })
        .unwrap_or_default();
    if thread_index >= threads.len() {
        return Err(PdfDocError::OutOfRange(format!(
            "article thread index {thread_index} out of range (count {})",
            threads.len()
        )));
    }
    let removed_thread = threads.remove(thread_index);

    // Collect bead IDs belonging to the deleted thread so we also clean pages' `/B` arrays.
    let mut removed_beads: BTreeSet<u32> = BTreeSet::new();
    if let Some(t_dict) = doc
        .resolve_val(&removed_thread)
        .and_then(|v| v.as_dict().cloned())
    {
        let mut cur = t_dict.get("F").cloned();
        let mut guard = 0usize;
        while let Some(b_val) = cur {
            guard += 1;
            if guard > 4096 {
                break;
            }
            let Some(bid) = b_val.as_ref_id() else {
                break;
            };
            if !removed_beads.insert(bid) {
                break;
            }
            cur = doc
                .resolve_obj(bid)
                .and_then(|v| v.as_dict().cloned())
                .and_then(|d| d.get("N").cloned());
        }
    }

    let mut overrides = BTreeMap::new();
    if threads.is_empty() {
        catalog.remove("Threads");
    } else {
        catalog.insert("Threads".into(), PdfVal::Array(threads));
    }
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    if !removed_beads.is_empty() {
        for pid in doc.page_objects()? {
            if let Some(mut pdict) = doc.get_dict(pid)
                && let Some(PdfVal::Array(b_arr)) = pdict.get("B").and_then(|v| doc.resolve_val(v))
            {
                let before = b_arr.len();
                let kept: Vec<PdfVal> = b_arr
                    .into_iter()
                    .filter(|v| v.as_ref_id().is_none_or(|id| !removed_beads.contains(&id)))
                    .collect();
                if kept.len() != before {
                    if kept.is_empty() {
                        pdict.remove("B");
                    } else {
                        pdict.insert("B".into(), PdfVal::Array(kept));
                    }
                    overrides.insert(pid, PdfVal::Dict(pdict));
                }
            }
        }
    }

    let mut dropped = removed_beads;
    if let Some(tid) = removed_thread.as_ref_id() {
        dropped.insert(tid);
    }
    let updated = rewrite_clean(&doc, &overrides, &BTreeMap::new(), &dropped);
    write_file_atomically(out_path, &updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_pdf::create_pdf_from_text;
    use crate::export_doc::PdfPaperSize;

    #[test]
    fn links_add_list_delete_and_auto_detect_urls() {
        let corpus_zlib =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let tmp = std::env::temp_dir().join(format!("ecclesia-links-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");

        let with_uri = tmp.join("with_uri.pdf");
        add_link_annotation(
            &corpus_zlib,
            0,
            [72.0, 700.0, 260.0, 720.0],
            &LinkTarget::Uri("https://example.org/docs".into()),
            &with_uri,
        )
        .expect("add uri link");

        let with_both = tmp.join("with_both.pdf");
        add_link_annotation(
            &with_uri,
            0,
            [72.0, 660.0, 220.0, 680.0],
            &LinkTarget::InternalPage {
                page: 1,
                y_pt: Some(720.0),
            },
            &with_both,
        )
        .expect("add internal link");

        let links = list_page_links(&with_both, 0).expect("list links");
        assert!(links.len() >= 2);
        assert!(
            links
                .iter()
                .any(|l| l.target == LinkTarget::Uri("https://example.org/docs".into()))
        );
        let target_idx = links
            .iter()
            .find(|l| l.target == LinkTarget::Uri("https://example.org/docs".into()))
            .expect("find added")
            .index;

        let after_del = tmp.join("after_del.pdf");
        delete_link_annotation(&with_both, 0, target_idx, &after_del).expect("delete link");
        let remaining = list_page_links(&after_del, 0).expect("list after del");
        assert_eq!(remaining.len() + 1, links.len());

        // Auto-detect URLs on a fresh text PDF containing URLs and emails.
        let url_pdf = tmp.join("raw_urls.pdf");
        let raw_bytes = create_pdf_from_text(
            "Links Sample",
            "Visit https://www.zlib.net/manual.html or contact support@example.org for details.",
            PdfPaperSize::A4,
        )
        .expect("create text pdf");
        std::fs::write(&url_pdf, raw_bytes).expect("write raw_urls");

        let linked_pdf = tmp.join("auto_linked.pdf");
        let added = auto_detect_url_links(&url_pdf, &linked_pdf).expect("auto detect");
        assert_eq!(added, 2, "expected 2 auto-detected links");
        let detected = list_page_links(&linked_pdf, 0).expect("list auto");
        assert!(
            detected
                .iter()
                .any(|l| l.target == LinkTarget::Uri("https://www.zlib.net/manual.html".into()))
        );
        assert!(
            detected
                .iter()
                .any(|l| l.target == LinkTarget::Uri("mailto:support@example.org".into()))
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn attachments_and_article_threads_round_trip_on_zlib_corpus() {
        let corpus_zlib =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let tmp =
            std::env::temp_dir().join(format!("ecclesia-protools-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");

        let payload_path = tmp.join("notes.txt");
        let payload = b"Attached engineering specification for zlib.";
        std::fs::write(&payload_path, payload).expect("write payload");

        let attached_pdf = tmp.join("attached.pdf");
        add_attachment(&corpus_zlib, &payload_path, "Spec note", &attached_pdf).expect("add att");
        let atts = list_attachments(&attached_pdf).expect("list atts");
        assert!(atts.iter().any(|a| a.name == "notes.txt"
            && a.description == "Spec note"
            && a.size_bytes == payload.len()));

        let extracted = tmp.join("notes_out.txt");
        extract_attachment(&attached_pdf, "notes.txt", &extracted).expect("extract att");
        assert_eq!(std::fs::read(&extracted).expect("read"), payload);

        let removed_pdf = tmp.join("removed_att.pdf");
        remove_attachment(&attached_pdf, "notes.txt", &removed_pdf).expect("remove att");
        assert!(
            !list_attachments(&removed_pdf)
                .expect("list after")
                .iter()
                .any(|a| a.name == "notes.txt")
        );

        // Article threads round-trip.
        let threaded_pdf = tmp.join("threaded.pdf");
        create_article_thread(
            &corpus_zlib,
            "Main Article",
            "Jean-loup Gailly",
            "Compression",
            &[
                ArticleBead {
                    page: 0,
                    rect: [50.0, 400.0, 290.0, 720.0],
                },
                ArticleBead {
                    page: 0,
                    rect: [310.0, 400.0, 550.0, 720.0],
                },
                ArticleBead {
                    page: 1,
                    rect: [50.0, 400.0, 290.0, 720.0],
                },
            ],
            &threaded_pdf,
        )
        .expect("create thread");

        let threads = list_article_threads(&threaded_pdf).expect("list threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].title, "Main Article");
        assert_eq!(threads[0].beads.len(), 3);
        assert_eq!(threads[0].beads[2].page, 1);

        let unthreaded_pdf = tmp.join("unthreaded.pdf");
        delete_article_thread(&threaded_pdf, 0, &unthreaded_pdf).expect("delete thread");
        assert!(
            list_article_threads(&unthreaded_pdf)
                .expect("empty")
                .is_empty()
        );

        // Ensure MuPDF opens final PDF cleanly.
        let doc = Document::open(&unthreaded_pdf).expect("mupdf opens final");
        assert!(doc.page_count().expect("pages") >= 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
