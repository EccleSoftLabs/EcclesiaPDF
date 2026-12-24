//! Staged multi-file Combine (Tool 3) and ISO 32000 PDF Portfolio (`/Collection` +
//! `/EmbeddedFiles`, Tool 4).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ecclesia_mupdf::Document;
use flate2::Compression;

use crate::create_pdf::{create_pdf_from_html, file_to_pdf_bytes};
use crate::export_doc::PdfPaperSize;
use crate::page_ops::pdf_doc::{
    ParsedPdf, PdfDocError, PdfVal, StreamEncoding, decode_stream_data, make_stream,
    read_file_bytes, rewrite_clean, write_file_atomically,
};
use crate::page_ops::{MergeSource, OutlineSynthesis, merge_pdfs};

/// Convenience result alias for combine and portfolio operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

// ---------------------------------------------------------------------------
// Tool 3: Staged Combine Files
// ---------------------------------------------------------------------------

/// One staged input file for [`combine_staged_files`].
#[derive(Debug, Clone, PartialEq)]
pub struct StagedCombineSource {
    /// Path to the source file (PDF, image, Markdown, HTML, or plain text).
    pub path: PathBuf,
    /// Optional bookmark title; defaults to the file stem when `None` or empty.
    pub title: Option<String>,
    /// Optional zero-based page indices (applicable to PDF sources; `None` includes all pages).
    pub page_range: Option<Vec<usize>>,
    /// Target paper size used when converting non-PDF inputs on the fly.
    pub paper: PdfPaperSize,
}

impl StagedCombineSource {
    /// Creates a staged source targeting all pages with A4 paper for non-PDF inputs.
    #[must_use]
    pub fn from_path(path: PathBuf) -> Self {
        Self {
            path,
            title: None,
            page_range: None,
            paper: PdfPaperSize::A4,
        }
    }
}

/// Summary produced by [`combine_staged_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombineReport {
    /// Destination PDF path written on disk.
    pub output_path: PathBuf,
    /// Number of input sources combined.
    pub sources_merged: usize,
    /// Total page count of the combined PDF.
    pub total_pages: usize,
    /// Output PDF file size in bytes.
    pub output_bytes: usize,
    /// Number of top-level outline bookmarks in the combined PDF.
    pub bookmarks_created: usize,
}

/// Combines mixed staged sources (PDFs with optional per-source page ranges, images, Markdown,
/// HTML, and plain text) into a single PDF written atomically to `out_path`.
///
/// When `auto_bookmarks` is `true`, each input source receives a top-level outline entry wrapping
/// any existing outlines from that source.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `sources` is empty or any file cannot be read, converted, merged,
/// or written.
pub fn combine_staged_files(
    sources: &[StagedCombineSource],
    out_path: &Path,
    auto_bookmarks: bool,
) -> Result<CombineReport> {
    if sources.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "combine_staged_files requires at least one source".into(),
        ));
    }

    let mut merge_sources = Vec::with_capacity(sources.len());
    for src in sources {
        let bytes = file_to_pdf_bytes(&src.path, src.paper)?;
        let title = src
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                src.path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Document")
                    .to_owned()
            });
        merge_sources.push(MergeSource {
            title,
            bytes,
            page_indices: src.page_range.clone(),
        });
    }

    let synthesis = if auto_bookmarks {
        OutlineSynthesis::PerFile
    } else {
        OutlineSynthesis::PreserveExisting
    };
    let merged = merge_pdfs(&merge_sources, synthesis)?;
    write_file_atomically(out_path, &merged)?;

    let doc = Document::from_bytes(&merged, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let total_pages = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let bookmarks_created = doc.outline().map(|o| o.len()).unwrap_or(0);

    Ok(CombineReport {
        output_path: out_path.to_path_buf(),
        sources_merged: sources.len(),
        total_pages,
        output_bytes: merged.len(),
        bookmarks_created,
    })
}

// ---------------------------------------------------------------------------
// Tool 4: PDF Portfolio (/Collection + /Names /EmbeddedFiles)
// ---------------------------------------------------------------------------

/// One file entry to embed when building a PDF Portfolio via [`create_pdf_portfolio`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortfolioEntry {
    /// Embedded file name shown in the portfolio listing (e.g. `"budget.xlsx"`).
    pub name: String,
    /// Optional human-readable description stored in `/Desc`.
    pub description: String,
    /// Raw file bytes to embed.
    pub bytes: Vec<u8>,
    /// Optional MIME media type (e.g. `"application/pdf"`, `"image/png"`).
    pub mime_type: Option<String>,
}

impl PortfolioEntry {
    /// Loads a [`PortfolioEntry`] from disk, inferring its filename and MIME type from `path`.
    ///
    /// # Errors
    ///
    /// Returns [`PdfDocError`] if `path` cannot be read.
    pub fn from_path(path: &Path, description: impl Into<String>) -> Result<Self> {
        let bytes = read_file_bytes(path)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_owned();
        let mime_type = Some(infer_mime_type(path).to_owned());
        Ok(Self {
            name,
            description: description.into(),
            bytes,
            mime_type,
        })
    }
}

/// Summary returned after creating a PDF Portfolio via [`create_pdf_portfolio`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortfolioSummary {
    /// Written portfolio PDF path.
    pub output_path: PathBuf,
    /// Cover sheet title.
    pub cover_title: String,
    /// Number of embedded files packaged in the portfolio.
    pub item_count: usize,
    /// Sum of uncompressed payload bytes across all embedded files.
    pub total_embedded_bytes: usize,
}

/// Metadata describing one embedded item inside a PDF Portfolio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortfolioItem {
    /// Embedded file name.
    pub name: String,
    /// Description from `/Desc` (empty if absent).
    pub description: String,
    /// Uncompressed payload size in bytes.
    pub size_bytes: usize,
    /// MIME media type from `/EF /F /Subtype` when declared.
    pub mime_type: Option<String>,
}

/// Infers a standard MIME type string from a file extension.
pub(crate) fn infer_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("txt" | "log") => "text/plain",
        Some("md" | "markdown") => "text/markdown",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("tif" | "tiff") => "image/tiff",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("rtf") => "application/rtf",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

/// Internal representation of an embedded file read from `/Names /EmbeddedFiles`.
#[derive(Debug, Clone)]
pub(crate) struct EmbeddedFileRecord {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) size_bytes: usize,
    pub(crate) mime_type: Option<String>,
    pub(crate) filespec_val: PdfVal,
    pub(crate) stream_ref_id: Option<u32>,
    pub(crate) inline_stream: Option<PdfVal>,
}

/// Walks an ISO 32000 name tree node (`/Names` and recursive `/Kids`) collecting `(name, value)` pairs.
fn collect_name_tree_pairs(
    doc: &ParsedPdf,
    node: &BTreeMap<String, PdfVal>,
    out: &mut Vec<(String, PdfVal)>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    if let Some(names_val) = node.get("Names")
        && let Some(PdfVal::Array(arr)) = doc.resolve_val(names_val)
    {
        for pair in arr.as_chunks::<2>().0 {
            let name = doc
                .resolve_val(&pair[0])
                .and_then(|v| v.as_text_string())
                .unwrap_or_default();
            if !name.is_empty() {
                out.push((name, pair[1].clone()));
            }
        }
    }
    if let Some(kids_val) = node.get("Kids")
        && let Some(PdfVal::Array(kids)) = doc.resolve_val(kids_val)
    {
        for kid in kids {
            if let Some(kid_dict) = doc.resolve_val(&kid).and_then(|v| v.as_dict().cloned()) {
                collect_name_tree_pairs(doc, &kid_dict, out, depth + 1);
            }
        }
    }
}

/// Reads all catalog-level `/Names /EmbeddedFiles` entries from `doc`.
pub(crate) fn read_catalog_embedded_files(doc: &ParsedPdf) -> Vec<EmbeddedFileRecord> {
    let Some(catalog) = doc.get_dict(doc.root_id) else {
        return Vec::new();
    };
    let Some(names_dict) = catalog
        .get("Names")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
    else {
        return Vec::new();
    };
    let Some(ef_tree) = names_dict
        .get("EmbeddedFiles")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
    else {
        return Vec::new();
    };

    let mut pairs = Vec::new();
    collect_name_tree_pairs(doc, &ef_tree, &mut pairs, 0);

    let mut records = Vec::with_capacity(pairs.len());
    for (tree_key, spec_ref_or_val) in pairs {
        let Some(spec_dict) = doc
            .resolve_val(&spec_ref_or_val)
            .and_then(|v| v.as_dict().cloned())
        else {
            continue;
        };
        let display_name = spec_dict
            .get("UF")
            .or_else(|| spec_dict.get("F"))
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_text_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(tree_key);
        let description = spec_dict
            .get("Desc")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_text_string())
            .unwrap_or_default();

        let ef_dict = spec_dict
            .get("EF")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_dict().cloned());
        let stm_entry = ef_dict
            .as_ref()
            .and_then(|d| d.get("UF").or_else(|| d.get("F")));

        let stream_ref_id = stm_entry.and_then(PdfVal::as_ref_id);
        let resolved_stm = stm_entry.and_then(|v| doc.resolve_val(v));
        let mut size_bytes = 0usize;
        let mut mime_type = None;
        if let Some(PdfVal::Stream { dict: sd, data }) = &resolved_stm {
            mime_type = sd
                .get("Subtype")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_name().map(str::to_owned));
            size_bytes = sd
                .get("Params")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_dict().cloned())
                .and_then(|p| p.get("Size").and_then(PdfVal::as_i64))
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or_else(|| {
                    decode_stream_data(sd, data)
                        .map(|d| d.len())
                        .unwrap_or(data.len())
                });
        }
        let inline_stream = if stream_ref_id.is_none() {
            resolved_stm
        } else {
            None
        };

        records.push(EmbeddedFileRecord {
            name: display_name,
            description,
            size_bytes,
            mime_type,
            filespec_val: spec_ref_or_val,
            stream_ref_id,
            inline_stream,
        });
    }
    records
}

/// Decodes the raw bytes of an [`EmbeddedFileRecord`].
pub(crate) fn extract_embedded_record_bytes(
    doc: &ParsedPdf,
    rec: &EmbeddedFileRecord,
) -> Result<Vec<u8>> {
    let stm = if let Some(id) = rec.stream_ref_id {
        doc.resolve_obj(id)
    } else {
        rec.inline_stream.clone()
    };
    match stm {
        Some(PdfVal::Stream { dict, data }) => decode_stream_data(&dict, &data),
        _ => Err(PdfDocError::InvalidPdf(format!(
            "embedded file `{}` has no readable stream",
            rec.name
        ))),
    }
}

/// Builds an `/EmbeddedFile` stream + `/Filespec` pair and inserts them into `extra`, returning
/// `(filespec_id, sorted_key)`.
pub(crate) fn alloc_embedded_file_objects(
    next_id: &mut u32,
    extra: &mut BTreeMap<u32, PdfVal>,
    name: &str,
    description: &str,
    bytes: &[u8],
    mime_type: Option<&str>,
) -> Result<u32> {
    let ef_id = *next_id;
    *next_id += 1;
    let mut params = BTreeMap::new();
    params.insert("Size".into(), PdfVal::Int(bytes.len() as i64));

    let mut ef_dict = BTreeMap::new();
    ef_dict.insert("Type".into(), PdfVal::Name("EmbeddedFile".into()));
    if let Some(mime) = mime_type
        && !mime.trim().is_empty()
    {
        ef_dict.insert("Subtype".into(), PdfVal::Name(mime.trim().to_owned()));
    }
    ef_dict.insert("Params".into(), PdfVal::Dict(params));
    let ef_stream = make_stream(
        ef_dict,
        bytes,
        StreamEncoding::Flate(Compression::default()),
    )?;
    extra.insert(ef_id, ef_stream);

    let spec_id = *next_id;
    *next_id += 1;
    let mut ef_map = BTreeMap::new();
    ef_map.insert("F".into(), PdfVal::Ref(ef_id, 0));
    ef_map.insert("UF".into(), PdfVal::Ref(ef_id, 0));

    let mut spec = BTreeMap::new();
    spec.insert("Type".into(), PdfVal::Name("Filespec".into()));
    spec.insert("F".into(), PdfVal::Str(name.as_bytes().to_vec()));
    spec.insert("UF".into(), PdfVal::Str(name.as_bytes().to_vec()));
    if !description.is_empty() {
        spec.insert("Desc".into(), PdfVal::Str(description.as_bytes().to_vec()));
    }
    spec.insert("EF".into(), PdfVal::Dict(ef_map));
    extra.insert(spec_id, PdfVal::Dict(spec));
    Ok(spec_id)
}

/// Rewrites Catalog `/Names /EmbeddedFiles` with the sorted `(name, filespec_val)` pairs.
pub(crate) fn write_catalog_embedded_files(
    doc: &ParsedPdf,
    mut entries: Vec<(String, PdfVal)>,
    collection_dict: Option<BTreeMap<String, PdfVal>>,
    extra: BTreeMap<u32, PdfVal>,
) -> Result<Vec<u8>> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut overrides = BTreeMap::new();
    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog missing".into()))?;

    let mut names_dict = catalog
        .get("Names")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
        .unwrap_or_default();

    if entries.is_empty() {
        names_dict.remove("EmbeddedFiles");
    } else {
        let mut arr = Vec::with_capacity(entries.len() * 2);
        for (name, val) in entries {
            arr.push(PdfVal::Str(name.into_bytes()));
            arr.push(val);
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

    if let Some(coll) = collection_dict {
        catalog.insert("Collection".into(), PdfVal::Dict(coll));
    }
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    Ok(rewrite_clean(doc, &overrides, &extra, &BTreeSet::new()))
}

fn build_portfolio_collection_dict() -> BTreeMap<String, PdfVal> {
    let make_field = |subtype: &str, label: &str, order: i64| {
        let mut f = BTreeMap::new();
        f.insert("Type".into(), PdfVal::Name("CollectionField".into()));
        f.insert("Subtype".into(), PdfVal::Name(subtype.into()));
        f.insert("N".into(), PdfVal::Str(label.as_bytes().to_vec()));
        f.insert("O".into(), PdfVal::Int(order));
        PdfVal::Dict(f)
    };
    let mut schema = BTreeMap::new();
    schema.insert("Name".into(), make_field("F", "File Name", 1));
    schema.insert("Description".into(), make_field("Desc", "Description", 2));
    schema.insert("Size".into(), make_field("Size", "Size", 3));

    let mut coll = BTreeMap::new();
    coll.insert("Type".into(), PdfVal::Name("Collection".into()));
    coll.insert("View".into(), PdfVal::Name("D".into()));
    coll.insert("Schema".into(), PdfVal::Dict(schema));
    coll
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

/// Creates a standards-compliant ISO 32000 PDF Portfolio (`/Collection` + `/EmbeddedFiles`) with
/// a rendered cover sheet manifest, written atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `items` is empty, an entry has an empty name, or serialization fails.
pub fn create_pdf_portfolio(
    cover_title: &str,
    items: &[PortfolioEntry],
    out_path: &Path,
) -> Result<PortfolioSummary> {
    if items.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "create_pdf_portfolio requires at least one item".into(),
        ));
    }
    for item in items {
        if item.name.trim().is_empty() {
            return Err(PdfDocError::InvalidOperation(
                "portfolio item name must not be empty".into(),
            ));
        }
    }

    let title = if cover_title.trim().is_empty() {
        "PDF Portfolio"
    } else {
        cover_title.trim()
    };

    // Build cover sheet HTML listing every packaged item.
    let mut rows_html = String::new();
    let mut total_embedded_bytes = 0usize;
    for item in items {
        total_embedded_bytes = total_embedded_bytes.saturating_add(item.bytes.len());
        let mime = item
            .mime_type
            .as_deref()
            .unwrap_or("application/octet-stream");
        let _ = writeln!(
            rows_html,
            "<tr><td>{}</td><td>{}</td><td>{} bytes</td><td>{}</td></tr>",
            html_escape(&item.name),
            html_escape(&item.description),
            item.bytes.len(),
            html_escape(mime),
        );
    }
    let cover_html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head><body>\
         <h1>{}</h1>\
         <p>PDF Portfolio containing {} embedded file(s) ({} bytes total).</p>\
         <table><thead><tr><th>File Name</th><th>Description</th><th>Size</th><th>Type</th></tr></thead>\
         <tbody>{}</tbody></table>\
         </body></html>",
        html_escape(title),
        items.len(),
        total_embedded_bytes,
        rows_html,
    );
    let cover_pdf = create_pdf_from_html(&cover_html, PdfPaperSize::A4)?;
    let doc = ParsedPdf::parse(&cover_pdf)?;

    let mut next_id = doc.next_obj_id();
    let mut extra = BTreeMap::new();
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let name = item.name.trim();
        let spec_id = alloc_embedded_file_objects(
            &mut next_id,
            &mut extra,
            name,
            &item.description,
            &item.bytes,
            item.mime_type.as_deref(),
        )?;
        entries.push((name.to_owned(), PdfVal::Ref(spec_id, 0)));
    }

    let final_bytes = write_catalog_embedded_files(
        &doc,
        entries,
        Some(build_portfolio_collection_dict()),
        extra,
    )?;
    write_file_atomically(out_path, &final_bytes)?;

    Ok(PortfolioSummary {
        output_path: out_path.to_path_buf(),
        cover_title: title.to_owned(),
        item_count: items.len(),
        total_embedded_bytes,
    })
}

/// Lists all embedded portfolio items from `pdf_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_path` cannot be read or parsed.
pub fn list_portfolio_items(pdf_path: &Path) -> Result<Vec<PortfolioItem>> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    Ok(read_catalog_embedded_files(&doc)
        .into_iter()
        .map(|r| PortfolioItem {
            name: r.name,
            description: r.description,
            size_bytes: r.size_bytes,
            mime_type: r.mime_type,
        })
        .collect())
}

/// Extracts the embedded portfolio item named `name` from `pdf_path` and writes it atomically to
/// `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be read or no item matches `name`.
pub fn extract_portfolio_item(pdf_path: &Path, name: &str, out_path: &Path) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let records = read_catalog_embedded_files(&doc);
    let rec = records
        .iter()
        .find(|r| r.name == name)
        .ok_or_else(|| PdfDocError::OutOfRange(format!("portfolio item `{name}` not found")))?;
    let payload = extract_embedded_record_bytes(&doc, rec)?;
    write_file_atomically(out_path, &payload)
}

/// Removes the embedded portfolio item named `name` from `pdf_path` and writes the updated PDF
/// atomically to `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be read or no item matches `name`.
pub fn remove_portfolio_item(pdf_path: &Path, name: &str, out_path: &Path) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let records = read_catalog_embedded_files(&doc);
    let initial_len = records.len();
    let kept: Vec<(String, PdfVal)> = records
        .into_iter()
        .filter(|r| r.name != name)
        .map(|r| (r.name, r.filespec_val))
        .collect();
    if kept.len() == initial_len {
        return Err(PdfDocError::OutOfRange(format!(
            "portfolio item `{name}` not found"
        )));
    }
    let updated = write_catalog_embedded_files(&doc, kept, None, BTreeMap::new())?;
    write_file_atomically(out_path, &updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_combine_merges_mixed_files_with_ranges_and_bookmarks() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let tmp =
            std::env::temp_dir().join(format!("ecclesia-combine-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");
        let out_pdf = tmp.join("combined.pdf");

        let report = combine_staged_files(
            &[
                StagedCombineSource {
                    path: corpus.join("zlib-manual.pdf"),
                    title: Some("Zlib Intro".into()),
                    page_range: Some(vec![0, 1]),
                    paper: PdfPaperSize::A4,
                },
                StagedCombineSource {
                    path: corpus.join("formats.png"),
                    title: Some("Sample Figure".into()),
                    page_range: None,
                    paper: PdfPaperSize::Letter,
                },
                StagedCombineSource {
                    path: corpus.join("formats.md"),
                    title: Some("Markdown Notes".into()),
                    page_range: None,
                    paper: PdfPaperSize::A4,
                },
            ],
            &out_pdf,
            true,
        )
        .expect("combine staged");

        assert_eq!(report.sources_merged, 3);
        assert!(report.total_pages >= 4);
        assert_eq!(report.bookmarks_created, 3);
        assert!(report.output_bytes > 500);

        let doc = Document::open(&out_pdf).expect("open combined");
        let outline = doc.outline().expect("outline");
        assert_eq!(outline[0].title, "Zlib Intro");
        assert_eq!(outline[1].title, "Sample Figure");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pdf_portfolio_create_list_extract_and_remove_round_trip() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let tmp =
            std::env::temp_dir().join(format!("ecclesia-portfolio-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");

        let zlib_entry =
            PortfolioEntry::from_path(&corpus.join("zlib-manual.pdf"), "Zlib reference PDF")
                .expect("load zlib");
        let note_bytes = b"Confidential project brief\nLine 2".to_vec();
        let note_entry = PortfolioEntry {
            name: "brief.txt".into(),
            description: "Project summary".into(),
            bytes: note_bytes.clone(),
            mime_type: Some("text/plain".into()),
        };

        let portfolio_path = tmp.join("project_portfolio.pdf");
        let summary = create_pdf_portfolio(
            "Project Archive 2026",
            &[zlib_entry.clone(), note_entry],
            &portfolio_path,
        )
        .expect("create portfolio");
        assert_eq!(summary.item_count, 2);
        assert_eq!(
            summary.total_embedded_bytes,
            zlib_entry.bytes.len() + note_bytes.len()
        );

        // Verify MuPDF recognizes the portfolio cover and attachments.
        let mupdf_doc = Document::open(&portfolio_path).expect("mupdf opens portfolio");
        assert!(mupdf_doc.page_count().expect("pages") >= 1);
        let mu_atts = mupdf_doc.attachments().expect("mupdf attachments");
        assert_eq!(mu_atts.len(), 2);

        // Verify Catalog /Collection is present.
        let parsed = ParsedPdf::parse(&std::fs::read(&portfolio_path).expect("read")).expect("p");
        let catalog = parsed.get_dict(parsed.root_id).expect("catalog");
        assert!(catalog.contains_key("Collection"));

        let listed = list_portfolio_items(&portfolio_path).expect("list");
        assert_eq!(listed.len(), 2);
        assert!(
            listed
                .iter()
                .any(|i| i.name == "brief.txt" && i.description == "Project summary")
        );

        let extracted_path = tmp.join("extracted_brief.txt");
        extract_portfolio_item(&portfolio_path, "brief.txt", &extracted_path).expect("extract");
        assert_eq!(std::fs::read(&extracted_path).expect("read"), note_bytes);

        let trimmed_path = tmp.join("portfolio_trimmed.pdf");
        remove_portfolio_item(&portfolio_path, "brief.txt", &trimmed_path).expect("remove");
        let after = list_portfolio_items(&trimmed_path).expect("list after remove");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "zlib-manual.pdf");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
