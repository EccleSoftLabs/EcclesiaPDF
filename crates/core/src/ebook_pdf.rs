//! Vector ebook and non-PDF document converter (EPUB, MOBI, PRC, FB2, XPS, OXPS, CBZ, SVG) to PDF.
//!
//! Uses MuPDF's native layout and document writer pipeline to preserve vector text, vector paths,
//! fonts, and embedded images, while preserving the source document's hierarchical table of
//! contents (`/Outlines`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ecclesia_mupdf::{Document, OutlineItem, Reflow, ReflowStyle, Writer, build_reflow_css};

use crate::create_pdf::PageOrientation;
use crate::export_doc::PdfPaperSize;
use crate::mrc_pdf::{MrcOutlineNode, build_outline_objects, count_outline_nodes};
use crate::page_ops::pdf_doc::{
    ParsedPdf, PdfDocError, PdfVal, read_file_bytes, rewrite_clean, write_file_atomically,
};

/// Minimum usable text area (width and height in points) preserved after subtracting margins.
const MIN_CONTENT_SPAN_PT: f32 = 72.0;

/// Minimum allowed paper dimension in PDF points.
const MIN_PAPER_DIM_PT: f32 = 36.0;

/// Minimum allowed reflow base font size in points.
const MIN_FONT_SIZE_PT: f32 = 6.0;

/// Maximum allowed reflow base font size in points.
const MAX_FONT_SIZE_PT: f32 = 48.0;

/// Monotonic counter ensuring unique temporary PDF filenames across concurrent conversions.
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Layout and page-selection options for converting ebooks and documents to PDF.
#[derive(Debug, Clone, PartialEq)]
pub struct EbookPdfOptions {
    /// Target paper size preset or custom dimensions (used for reflowable formats).
    pub paper: PdfPaperSize,
    /// Portrait or landscape orientation (used for reflowable formats).
    pub orientation: PageOrientation,
    /// Margins in PDF points `[top, right, bottom, left]` (default `[54.0, 54.0, 54.0, 54.0]`).
    pub margins_pt: [f32; 4],
    /// Base reflow font size in points (default `11.0`, clamped to `6.0..=48.0`).
    pub font_size_pt: f32,
    /// Optional custom serif/sans body font family for reflowable books (EPUB/MOBI/FB2).
    pub font_family: Option<String>,
    /// Optional 0-based page indices to include (`None` converts all pages).
    pub pages: Option<Vec<usize>>,
}

impl Default for EbookPdfOptions {
    fn default() -> Self {
        Self {
            paper: PdfPaperSize::A4,
            orientation: PageOrientation::Portrait,
            margins_pt: [54.0, 54.0, 54.0, 54.0],
            font_size_pt: 11.0,
            font_family: None,
            pages: None,
        }
    }
}

/// Summary metrics returned after converting an ebook or document to PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EbookConvertReport {
    /// Number of pages written to the output PDF.
    pub page_count: usize,
    /// Size of the source input bytes.
    pub input_bytes: u64,
    /// Size of the generated PDF bytes.
    pub output_bytes: u64,
    /// Total hierarchical outline entries preserved in the output PDF.
    pub outline_entries: usize,
}

/// RAII drop guard that removes a temporary file on exit, even on error or panic unwind.
struct TempFileGuard(PathBuf);

impl TempFileGuard {
    fn new_pdf_temp() -> Self {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ecclesia-ebook-{}-{seq}.pdf", std::process::id()));
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Returns `true` when `ext` (with or without leading dot, case-insensitive) names a MuPDF-backed
/// ebook or document format handled directly (`epub`, `mobi`, `prc`, `fb2`, `xps`, `oxps`, `cbz`,
/// `svg`).
#[must_use]
pub fn is_mupdf_ebook_or_doc_ext(ext: &str) -> bool {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "epub" | "mobi" | "prc" | "fb2" | "xps" | "oxps" | "cbz" | "svg"
    )
}

/// Returns `true` when `ext` names any ebook, document, or markup format converted with full
/// [`EbookPdfOptions`] layout support (`epub`, `mobi`, `prc`, `fb2`, `xps`, `oxps`, `cbz`, `svg`,
/// `md`, `markdown`, `mkd`, `mdown`, `html`, `htm`, `xhtml`).
#[must_use]
pub fn is_convertible_ebook_or_markup_ext(ext: &str) -> bool {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    is_mupdf_ebook_or_doc_ext(&normalized)
        || matches!(
            normalized.as_str(),
            "md" | "markdown" | "mkd" | "mdown" | "html" | "htm" | "xhtml"
        )
}

fn is_markdown_hint(hint: &str) -> bool {
    let lower = hint.trim().to_ascii_lowercase();
    let ext = lower
        .rsplit('.')
        .next()
        .unwrap_or(lower.as_str())
        .trim_start_matches('.');
    matches!(ext, "md" | "markdown" | "mkd" | "mdown")
}

fn is_html_hint(hint: &str) -> bool {
    let lower = hint.trim().to_ascii_lowercase();
    if lower == "text/html" || lower == "application/xhtml+xml" {
        return true;
    }
    let ext = lower
        .rsplit('.')
        .next()
        .unwrap_or(lower.as_str())
        .trim_start_matches('.');
    matches!(ext, "html" | "htm" | "xhtml")
}

/// Converts in-memory ebook or document bytes into a vector-preserving PDF using MuPDF.
///
/// `extension_hint` may be a bare extension (such as `"epub"` or `"svg"`), a filename
/// (`"book.epub"`), or a MIME type (`"application/epub+zip"`).
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidOperation`] if page dimensions are invalid, the document has zero
/// pages, or `options.pages` is empty. Returns [`PdfDocError::OutOfRange`] if any index in
/// `options.pages` exceeds the document's page count. Returns [`PdfDocError::InvalidPdf`] if MuPDF
/// cannot open, lay out, or write the PDF.
pub fn convert_ebook_bytes_to_pdf(
    bytes: &[u8],
    extension_hint: &str,
    options: &EbookPdfOptions,
) -> Result<(Vec<u8>, EbookConvertReport), PdfDocError> {
    if bytes.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "cannot convert empty input bytes to PDF".into(),
        ));
    }
    let owned_html: Option<Vec<u8>> = if is_markdown_hint(extension_hint) {
        let md = String::from_utf8_lossy(bytes);
        let html_body = crate::markdown_pdf::markdown_to_html(&md);
        Some(
            format!(
                "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head><body>{html_body}</body></html>"
            )
            .into_bytes(),
        )
    } else if is_html_hint(extension_hint) {
        let raw_html = String::from_utf8_lossy(bytes);
        let trimmed = raw_html.trim();
        if trimmed.to_ascii_lowercase().contains("<html") {
            None
        } else {
            Some(
                format!(
                    "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head><body>{trimmed}</body></html>"
                )
                .into_bytes(),
            )
        }
    } else {
        None
    };
    let (open_bytes, magic) = if let Some(ref html_bytes) = owned_html {
        (html_bytes.as_slice(), "document.html".to_owned())
    } else if is_html_hint(extension_hint) {
        (bytes, "document.html".to_owned())
    } else {
        (bytes, normalize_magic_hint(extension_hint))
    };
    let mut doc = Document::from_bytes(open_bytes, &magic)
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;

    if doc
        .is_reflowable()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?
    {
        apply_reflow_layout(&mut doc, options)?;
    }

    let total_pages = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    if total_pages == 0 {
        return Err(PdfDocError::InvalidOperation(
            "source document contains zero pages".into(),
        ));
    }

    let selected = resolve_page_selection(options.pages.as_deref(), total_pages)?;
    let src_outline = doc.outline().unwrap_or_default();
    let mut mapped_outlines = remap_outline_items(&src_outline, &selected);
    let need_outline_text_fallback = has_unresolved_outline_pages(&src_outline);
    let mut normalized_page_texts = if need_outline_text_fallback {
        Vec::with_capacity(selected.len())
    } else {
        Vec::new()
    };

    let tmp_guard = TempFileGuard::new_pdf_temp();
    {
        let mut writer = Writer::new(tmp_guard.path(), Some("pdf"), Some("compress"))
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        for &page_idx in &selected {
            let page = doc
                .load_page(page_idx)
                .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
            if need_outline_text_fallback {
                let text = page.text(None).and_then(|st| st.text()).unwrap_or_default();
                normalized_page_texts.push(normalize_match_text(&text));
            }
            writer
                .write_page(&page)
                .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        }
        writer
            .close()
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    }

    if need_outline_text_fallback {
        let mut min_page = 0usize;
        resolve_missing_outline_pages(&mut mapped_outlines, &normalized_page_texts, &mut min_page);
    }

    let mut pdf_bytes = read_file_bytes(tmp_guard.path())?;
    drop(tmp_guard);

    let outline_entries = if !mapped_outlines.is_empty() {
        pdf_bytes = inject_outlines_if_missing(&pdf_bytes, &mapped_outlines)?;
        count_outline_nodes(&mapped_outlines)
    } else {
        0
    };

    let report = EbookConvertReport {
        page_count: selected.len(),
        input_bytes: bytes.len() as u64,
        output_bytes: pdf_bytes.len() as u64,
        outline_entries,
    };
    Ok((pdf_bytes, report))
}

/// Reads an ebook or document from `input` and converts it to PDF bytes in memory.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the file cannot be read or conversion fails.
pub fn convert_ebook_file_to_pdf(
    input: &Path,
    options: &EbookPdfOptions,
) -> Result<(Vec<u8>, EbookConvertReport), PdfDocError> {
    let bytes = read_file_bytes(input)?;
    let hint = input
        .file_name()
        .and_then(|n| n.to_str())
        .or_else(|| input.extension().and_then(|e| e.to_str()))
        .unwrap_or("document.epub");
    convert_ebook_bytes_to_pdf(&bytes, hint, options)
}

/// Converts an ebook or document file at `input` and writes the resulting PDF atomically to
/// `output`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, conversion, or atomic file write fails.
pub fn convert_ebook_to_pdf_file(
    input: &Path,
    output: &Path,
    options: &EbookPdfOptions,
) -> Result<EbookConvertReport, PdfDocError> {
    let (pdf_bytes, report) = convert_ebook_file_to_pdf(input, options)?;
    write_file_atomically(output, &pdf_bytes)?;
    Ok(report)
}

fn normalize_magic_hint(extension_hint: &str) -> String {
    let trimmed = extension_hint.trim();
    if trimmed.is_empty() {
        return "document.epub".to_owned();
    }
    if trimmed.contains('/') {
        return trimmed.to_owned();
    }
    if trimmed.starts_with('.') {
        return format!("document{trimmed}");
    }
    if trimmed.contains('.') {
        return trimmed.to_owned();
    }
    format!("document.{trimmed}")
}

fn apply_reflow_layout(doc: &mut Document, options: &EbookPdfOptions) -> Result<(), PdfDocError> {
    let (raw_w, raw_h) = options.paper.dimensions_or_a4();
    let (page_w, page_h) = match options.orientation {
        PageOrientation::Portrait => (raw_w, raw_h),
        PageOrientation::Landscape => (raw_h, raw_w),
    };
    if !page_w.is_finite()
        || !page_h.is_finite()
        || page_w < MIN_PAPER_DIM_PT
        || page_h < MIN_PAPER_DIM_PT
    {
        return Err(PdfDocError::InvalidOperation(
            "paper dimensions must be finite and at least 36 pt".into(),
        ));
    }

    let [mt, mr, mb, ml] = clamp_margins(options.margins_pt, page_w, page_h);
    let margin_css = format!(
        "@page {{\n\
           margin-top: {mt:.2}pt !important;\n\
           margin-right: {mr:.2}pt !important;\n\
           margin-bottom: {mb:.2}pt !important;\n\
           margin-left: {ml:.2}pt !important;\n\
         }}\n"
    );
    let user_css = build_reflow_css(options.font_family.as_deref(), Some(&margin_css));
    let style = ReflowStyle {
        use_document_css: true,
        font_family: options.font_family.clone(),
        user_css,
        ..ReflowStyle::default()
    };
    doc.set_reflow_style(&style)
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;

    let font_size = if options.font_size_pt.is_finite() {
        options
            .font_size_pt
            .clamp(MIN_FONT_SIZE_PT, MAX_FONT_SIZE_PT)
    } else {
        11.0
    };
    doc.reflow(
        Reflow {
            width: page_w,
            height: page_h,
            font_size,
        },
        None,
    )
    .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    Ok(())
}

fn clamp_margins(margins: [f32; 4], page_w: f32, page_h: f32) -> [f32; 4] {
    let mut top = if margins[0].is_finite() {
        margins[0].max(0.0)
    } else {
        54.0
    };
    let mut right = if margins[1].is_finite() {
        margins[1].max(0.0)
    } else {
        54.0
    };
    let mut bottom = if margins[2].is_finite() {
        margins[2].max(0.0)
    } else {
        54.0
    };
    let mut left = if margins[3].is_finite() {
        margins[3].max(0.0)
    } else {
        54.0
    };

    // Keep MuPDF's inner content area >= MIN_CONTENT_SPAN_PT so fz_layout_html preserves the exact
    // requested paper bounds without auto-expanding the page box.
    let max_horiz = (page_w - MIN_CONTENT_SPAN_PT).max(0.0);
    if left + right > max_horiz && left + right > 0.0 {
        let scale = max_horiz / (left + right);
        left *= scale;
        right *= scale;
    }
    let max_vert = (page_h - MIN_CONTENT_SPAN_PT).max(0.0);
    if top + bottom > max_vert && top + bottom > 0.0 {
        let scale = max_vert / (top + bottom);
        top *= scale;
        bottom *= scale;
    }
    [top, right, bottom, left]
}

fn resolve_page_selection(
    requested: Option<&[usize]>,
    total_pages: usize,
) -> Result<Vec<usize>, PdfDocError> {
    match requested {
        None => Ok((0..total_pages).collect()),
        Some(indices) => {
            if indices.is_empty() {
                return Err(PdfDocError::InvalidOperation(
                    "page selection must include at least one page".into(),
                ));
            }
            for &idx in indices {
                if idx >= total_pages {
                    return Err(PdfDocError::OutOfRange(format!(
                        "page index {idx} out of range (document has {total_pages} pages)"
                    )));
                }
            }
            Ok(indices.to_vec())
        }
    }
}

fn remap_outline_items(items: &[OutlineItem], selected_pages: &[usize]) -> Vec<MrcOutlineNode> {
    let mut page_map: HashMap<usize, usize> = HashMap::with_capacity(selected_pages.len());
    for (out_idx, &src_idx) in selected_pages.iter().enumerate() {
        page_map.entry(src_idx).or_insert(out_idx);
    }
    remap_outline_level(items, &page_map)
}

fn remap_outline_level(
    items: &[OutlineItem],
    page_map: &HashMap<usize, usize>,
) -> Vec<MrcOutlineNode> {
    items
        .iter()
        .map(|item| MrcOutlineNode {
            title: item.title.clone(),
            page_index: item.page.and_then(|p| page_map.get(&p).copied()),
            children: remap_outline_level(&item.children, page_map),
        })
        .collect()
}

fn has_unresolved_outline_pages(items: &[OutlineItem]) -> bool {
    items.iter().any(|item| {
        (item.page.is_none() && !item.title.trim().is_empty())
            || has_unresolved_outline_pages(&item.children)
    })
}

fn normalize_match_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn resolve_missing_outline_pages(
    nodes: &mut [MrcOutlineNode],
    page_texts: &[String],
    min_page: &mut usize,
) {
    for node in nodes {
        if let Some(p) = node.page_index {
            *min_page = (*min_page).max(p);
        } else {
            let needle = normalize_match_text(&node.title);
            if !needle.is_empty() {
                let found = page_texts
                    .iter()
                    .enumerate()
                    .skip(*min_page)
                    .find(|(_, text)| text.contains(&needle))
                    .or_else(|| {
                        page_texts
                            .iter()
                            .enumerate()
                            .take(*min_page)
                            .find(|(_, text)| text.contains(&needle))
                    })
                    .map(|(idx, _)| idx);
                if let Some(idx) = found {
                    node.page_index = Some(idx);
                    *min_page = (*min_page).max(idx);
                }
            }
        }
        resolve_missing_outline_pages(&mut node.children, page_texts, min_page);
    }
}

fn inject_outlines_if_missing(
    pdf_bytes: &[u8],
    outlines: &[MrcOutlineNode],
) -> Result<Vec<u8>, PdfDocError> {
    if outlines.is_empty() {
        return Ok(pdf_bytes.to_vec());
    }
    let parsed = ParsedPdf::parse(pdf_bytes)?;
    let mut catalog = parsed
        .get_dict(parsed.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog object missing".into()))?;
    if catalog.contains_key("Outlines") {
        return Ok(pdf_bytes.to_vec());
    }

    let page_ids = parsed.page_objects()?;
    let Some((outlines_root_id, objs)) =
        build_outline_objects(outlines, &page_ids, parsed.next_obj_id())
    else {
        return Ok(pdf_bytes.to_vec());
    };
    let extra: BTreeMap<u32, PdfVal> = objs.into_iter().collect();

    catalog.insert("Outlines".into(), PdfVal::Ref(outlines_root_id, 0));
    let mut overrides = BTreeMap::new();
    overrides.insert(parsed.root_id, PdfVal::Dict(catalog));

    Ok(rewrite_clean(&parsed, &overrides, &extra, &BTreeSet::new()))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write as _};

    use ecclesia_mupdf::{Background, Document, Matrix};
    use image::ExtendedColorType;
    use image::codecs::png::PngEncoder;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::create_pdf::create_pdf_from_files;

    fn build_minimal_epub() -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let deflated =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

            zip.start_file("mimetype", stored).expect("mimetype");
            zip.write_all(b"application/epub+zip").expect("write mime");

            zip.start_file("META-INF/container.xml", deflated)
                .expect("container");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
            )
            .expect("write container");

            zip.start_file("OEBPS/content.opf", deflated).expect("opf");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:ecclesia-test-epub</dc:identifier>
    <dc:title>Ecclesia Vector Book</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#,
            )
            .expect("write opf");

            zip.start_file("OEBPS/nav.xhtml", deflated).expect("nav");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
  <head><title>Contents</title></head>
  <body>
    <nav epub:type="toc">
      <h1>Table of Contents</h1>
      <ol>
        <li><a href="ch1.xhtml">Chapter One: Beginnings</a></li>
        <li><a href="ch2.xhtml">Chapter Two: Epilogue</a></li>
      </ol>
    </nav>
  </body>
</html>"#,
            )
            .expect("write nav");

            zip.start_file("OEBPS/toc.ncx", deflated).expect("ncx");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:ecclesia-test-epub"/></head>
  <docTitle><text>Ecclesia Vector Book</text></docTitle>
  <navMap>
    <navPoint id="p1" playOrder="1">
      <navLabel><text>Chapter One: Beginnings</text></navLabel>
      <content src="ch1.xhtml"/>
    </navPoint>
    <navPoint id="p2" playOrder="2">
      <navLabel><text>Chapter Two: Epilogue</text></navLabel>
      <content src="ch2.xhtml"/>
    </navPoint>
  </navMap>
</ncx>"#,
            )
            .expect("write ncx");

            zip.start_file("OEBPS/ch1.xhtml", deflated).expect("ch1");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <head><title>Chapter One</title></head>
  <body>
    <h1>Chapter One: Beginnings</h1>
    <p>Selectable EPUB vector typography for EcclesiaPDF conversion tests.</p>
  </body>
</html>"#,
            )
            .expect("write ch1");

            zip.start_file("OEBPS/ch2.xhtml", deflated).expect("ch2");
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <head><title>Chapter Two</title></head>
  <body>
    <h1>Chapter Two: Epilogue</h1>
    <p>Second chapter text confirming multi-page EPUB outline navigation.</p>
  </body>
</html>"#,
            )
            .expect("write ch2");

            zip.finish().expect("finish epub zip");
        }
        cursor.into_inner()
    }

    fn build_minimal_fb2() -> Vec<u8> {
        br#"<?xml version="1.0" encoding="UTF-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info>
      <book-title>FictionBook Sample</book-title>
      <lang>en</lang>
    </title-info>
  </description>
  <body>
    <section>
      <title><p>FB2 Vector Section</p></title>
      <p>Clean vector FictionBook paragraph rendered onto ISO A4.</p>
    </section>
  </body>
</FictionBook>"#
            .to_vec()
    }

    fn build_minimal_svg() -> Vec<u8> {
        br##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="320" height="160" viewBox="0 0 320 160">
  <rect x="0" y="0" width="320" height="160" fill="#ffffff"/>
  <rect x="16" y="16" width="288" height="128" fill="#eef4ff" stroke="#1e40af" stroke-width="2"/>
  <text x="40" y="92" font-size="22" fill="#111827">SVG Vector Label</text>
</svg>"##
            .to_vec()
    }

    fn build_minimal_cbz() -> Vec<u8> {
        // 32x32 solid teal PNG inside a CBZ archive.
        let mut rgb = Vec::with_capacity(32 * 32 * 3);
        for _ in 0..(32 * 32) {
            rgb.extend_from_slice(&[20, 150, 160]);
        }
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(&mut png_bytes);
        image::ImageEncoder::write_image(encoder, &rgb, 32, 32, ExtendedColorType::Rgb8)
            .expect("encode png");

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("001.png", stored).expect("cbz page");
            zip.write_all(&png_bytes).expect("write png");
            zip.finish().expect("finish cbz");
        }
        cursor.into_inner()
    }

    #[test]
    fn ebook_pdf_converts_epub_fb2_svg_and_cbz_to_vector_pdfs_with_outlines() {
        assert!(is_mupdf_ebook_or_doc_ext("epub"));
        assert!(is_mupdf_ebook_or_doc_ext(".MOBI"));
        assert!(is_mupdf_ebook_or_doc_ext("prc"));
        assert!(is_mupdf_ebook_or_doc_ext("fb2"));
        assert!(is_mupdf_ebook_or_doc_ext("xps"));
        assert!(is_mupdf_ebook_or_doc_ext("oxps"));
        assert!(is_mupdf_ebook_or_doc_ext("cbz"));
        assert!(is_mupdf_ebook_or_doc_ext("svg"));
        assert!(!is_mupdf_ebook_or_doc_ext("pdf"));
        assert!(!is_mupdf_ebook_or_doc_ext("txt"));

        // 1. EPUB -> US Letter vector PDF with preserved TOC outline.
        let epub = build_minimal_epub();
        let epub_opts = EbookPdfOptions {
            paper: PdfPaperSize::Letter,
            orientation: PageOrientation::Portrait,
            margins_pt: [48.0, 48.0, 48.0, 48.0],
            font_size_pt: 11.0,
            font_family: None,
            pages: None,
        };
        let (epub_pdf, epub_report) =
            convert_ebook_bytes_to_pdf(&epub, "epub", &epub_opts).expect("convert epub");
        assert!(epub_report.page_count >= 2);
        assert_eq!(epub_report.input_bytes, epub.len() as u64);
        assert_eq!(epub_report.output_bytes, epub_pdf.len() as u64);
        assert!(
            epub_report.outline_entries >= 2,
            "expected preserved EPUB outline entries, got {}",
            epub_report.outline_entries
        );

        let epub_doc = Document::from_bytes(&epub_pdf, "application/pdf").expect("open epub pdf");
        assert_eq!(
            epub_doc.page_count().expect("count"),
            epub_report.page_count
        );
        let b0 = epub_doc.load_page(0).expect("p0").bounds().expect("bounds");
        assert!(
            (b0.width() - 612.0).abs() < 0.5 && (b0.height() - 792.0).abs() < 0.5,
            "expected US Letter bounds (612x792), got {b0:?}"
        );
        let mut all_epub_text = String::new();
        for p in 0..epub_report.page_count {
            let t = epub_doc
                .load_page(p)
                .expect("load p")
                .text(None)
                .expect("stext")
                .text()
                .expect("text");
            all_epub_text.push_str(&t);
            all_epub_text.push('\n');
        }
        assert!(
            all_epub_text.contains("Selectable EPUB vector typography"),
            "missing chapter 1 text: {all_epub_text:?}"
        );
        assert!(
            all_epub_text.contains("Second chapter text"),
            "missing chapter 2 text: {all_epub_text:?}"
        );
        let epub_outline = epub_doc.outline().expect("epub pdf outline");
        assert!(
            epub_outline.len() >= 2,
            "expected preserved PDF outline from EPUB TOC, got {epub_outline:?}"
        );
        assert!(epub_outline[0].title.contains("Chapter One"));
        assert_eq!(epub_outline[0].page, Some(0));
        assert!(epub_outline[1].title.contains("Chapter Two"));
        assert_eq!(epub_outline[1].page, Some(1));

        // 2. FB2 -> A4 vector PDF.
        let fb2 = build_minimal_fb2();
        let (fb2_pdf, fb2_report) =
            convert_ebook_bytes_to_pdf(&fb2, "fb2", &EbookPdfOptions::default())
                .expect("convert fb2");
        assert!(fb2_report.page_count >= 1);
        let fb2_doc = Document::from_bytes(&fb2_pdf, "application/pdf").expect("open fb2 pdf");
        let fb2_bounds = fb2_doc.load_page(0).expect("p0").bounds().expect("b");
        assert!(
            (fb2_bounds.width() - 595.28).abs() < 0.6 && (fb2_bounds.height() - 841.89).abs() < 0.6,
            "expected ISO A4 bounds, got {fb2_bounds:?}"
        );
        let fb2_text = fb2_doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(
            fb2_text.contains("Clean vector FictionBook paragraph"),
            "missing FB2 vector text: {fb2_text:?}"
        );

        // 3. SVG -> vector PDF preserving exact SVG dimensions and vector text.
        let svg = build_minimal_svg();
        let (svg_pdf, svg_report) =
            convert_ebook_bytes_to_pdf(&svg, "svg", &EbookPdfOptions::default())
                .expect("convert svg");
        assert_eq!(svg_report.page_count, 1);
        let svg_doc = Document::from_bytes(&svg_pdf, "application/pdf").expect("open svg pdf");
        let svg_text = svg_doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(
            svg_text.contains("SVG Vector Label"),
            "missing SVG vector text: {svg_text:?}"
        );

        // 4. CBZ -> PDF with rendered page image.
        let cbz = build_minimal_cbz();
        let (cbz_pdf, cbz_report) =
            convert_ebook_bytes_to_pdf(&cbz, "cbz", &EbookPdfOptions::default())
                .expect("convert cbz");
        assert_eq!(cbz_report.page_count, 1);
        let cbz_doc = Document::from_bytes(&cbz_pdf, "application/pdf").expect("open cbz pdf");
        let cbz_pix = cbz_doc
            .load_page(0)
            .expect("p0")
            .render(&Matrix::IDENTITY, Background::White)
            .expect("render cbz");
        let mid_off = ((cbz_pix.height() / 2) as usize) * cbz_pix.stride()
            + ((cbz_pix.width() / 2) as usize) * cbz_pix.components();
        let s = cbz_pix.samples();
        assert!(
            (i16::from(s[mid_off]) - 20).abs() <= 4
                && (i16::from(s[mid_off + 1]) - 150).abs() <= 4
                && (i16::from(s[mid_off + 2]) - 160).abs() <= 4,
            "expected teal CBZ pixel (20, 150, 160), got ({}, {}, {})",
            s[mid_off],
            s[mid_off + 1],
            s[mid_off + 2]
        );
    }

    #[test]
    fn create_pdf_from_files_converts_epub_and_svg_without_dumping_binary() {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let epub_path = std::env::temp_dir().join(format!("ecclesia-create-epub-{pid}-{seq}.epub"));
        let svg_path = std::env::temp_dir().join(format!("ecclesia-create-svg-{pid}-{seq}.svg"));
        let _epub_guard = TempFileGuard(epub_path.clone());
        let _svg_guard = TempFileGuard(svg_path.clone());

        std::fs::write(&epub_path, build_minimal_epub()).expect("write tmp epub");
        std::fs::write(&svg_path, build_minimal_svg()).expect("write tmp svg");

        let merged = create_pdf_from_files(&[epub_path, svg_path], PdfPaperSize::A4)
            .expect("create_pdf_from_files epub+svg");
        let doc = Document::from_bytes(&merged, "application/pdf").expect("open merged");
        let count = doc.page_count().expect("count");
        assert!(
            count >= 3,
            "expected at least 3 pages (2 EPUB + 1 SVG), got {count}"
        );

        let mut full_text = String::new();
        for p in 0..count {
            let t = doc
                .load_page(p)
                .expect("load p")
                .text(None)
                .expect("stext")
                .text()
                .expect("text");
            full_text.push_str(&t);
            full_text.push('\n');
        }
        assert!(
            !full_text.contains("META-INF/container.xml")
                && !full_text.contains("application/epub+zip"),
            "EPUB binary/ZIP contents must not be dumped as raw text: {full_text:?}"
        );
        assert!(
            full_text.contains("Selectable EPUB vector typography"),
            "expected EPUB prose in merged PDF: {full_text:?}"
        );
        assert!(
            full_text.contains("SVG Vector Label"),
            "expected SVG vector text in merged PDF: {full_text:?}"
        );

        let outline = doc.outline().expect("merged outline");
        assert_eq!(
            outline.len(),
            2,
            "expected 2 per-file bookmarks, got {outline:?}"
        );
    }

    #[test]
    fn ebook_pdf_supports_landscape_page_subset_and_file_write() {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let epub_path = std::env::temp_dir().join(format!("ecclesia-ebook-in-{pid}-{seq}.epub"));
        let out_pdf = std::env::temp_dir().join(format!("ecclesia-ebook-out-{pid}-{seq}.pdf"));
        let _in_guard = TempFileGuard(epub_path.clone());
        let _out_guard = TempFileGuard(out_pdf.clone());

        std::fs::write(&epub_path, build_minimal_epub()).expect("write epub");
        let opts = EbookPdfOptions {
            paper: PdfPaperSize::Letter,
            orientation: PageOrientation::Landscape,
            margins_pt: [36.0, 36.0, 36.0, 36.0],
            font_size_pt: 12.0,
            font_family: None,
            pages: Some(vec![1]),
        };
        let report = convert_ebook_to_pdf_file(&epub_path, &out_pdf, &opts).expect("convert file");
        assert_eq!(report.page_count, 1);

        let pdf_bytes = std::fs::read(&out_pdf).expect("read out pdf");
        let doc = Document::from_bytes(&pdf_bytes, "application/pdf").expect("open out pdf");
        assert_eq!(doc.page_count().expect("count"), 1);
        let bounds = doc.load_page(0).expect("p0").bounds().expect("bounds");
        assert!(
            (bounds.width() - 792.0).abs() < 0.5 && (bounds.height() - 612.0).abs() < 0.5,
            "expected Landscape US Letter (792x612), got {bounds:?}"
        );
        let text = doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(text.contains("Second chapter text"));
        // Chapter Two's outline entry was originally page 1; after selecting [1] it remaps to page 0.
        let outline = doc.outline().expect("outline");
        assert!(outline.len() >= 2);
        assert_eq!(outline[0].page, None);
        assert_eq!(outline[1].page, Some(0));
    }

    #[test]
    fn ebook_pdf_honors_landscape_margins_and_font_options_for_markdown_and_html() {
        let md = b"# Quarterly Notes\n\nLandscape **Markdown** layout verification.\n";
        let opts = EbookPdfOptions {
            paper: PdfPaperSize::Letter,
            orientation: PageOrientation::Landscape,
            margins_pt: [36.0, 36.0, 36.0, 36.0],
            font_size_pt: 13.0,
            font_family: None,
            pages: Some(vec![0]),
        };
        let (pdf, report) =
            convert_ebook_bytes_to_pdf(md, "md", &opts).expect("convert markdown with options");
        assert_eq!(report.page_count, 1);
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open md pdf");
        let bounds = doc.load_page(0).expect("p0").bounds().expect("bounds");
        assert!(
            (bounds.width() - 792.0).abs() < 0.5 && (bounds.height() - 612.0).abs() < 0.5,
            "expected Landscape Letter for .md, got {bounds:?}"
        );
        let text = doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(text.contains("Quarterly Notes"));
        assert!(text.contains("Landscape Markdown layout verification."));

        let html = b"<h1>HTML Report</h1><p>Full options honored.</p>";
        let (html_pdf, html_report) =
            convert_ebook_bytes_to_pdf(html, "html", &opts).expect("convert html with options");
        assert_eq!(html_report.page_count, 1);
        let hdoc = Document::from_bytes(&html_pdf, "application/pdf").expect("open html pdf");
        let hbounds = hdoc.load_page(0).expect("p0").bounds().expect("bounds");
        assert!((hbounds.width() - 792.0).abs() < 0.5 && (hbounds.height() - 612.0).abs() < 0.5);
    }
}
