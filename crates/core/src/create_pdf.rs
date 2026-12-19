//! Create new PDF documents from scratch, plain text, HTML, Markdown, or mixed source files
//! (Tool 1).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ecclesia_mupdf::html_to_paged_pdf;
use flate2::Compression;

use crate::ebook_pdf::{EbookPdfOptions, convert_ebook_bytes_to_pdf, is_mupdf_ebook_or_doc_ext};
use crate::export_doc::{ImageInput, PdfPaperSize, images_to_pdf};
use crate::markdown_pdf::markdown_to_html;
use crate::page_ops::pdf_doc::{
    PdfDocError, PdfVal, RawPdfWriter, StreamEncoding, fmt_f32, make_stream, read_file_bytes,
    rect_val,
};
use crate::page_ops::{MergeSource, OutlineSynthesis, merge_pdfs};

/// Convenience result alias for PDF creation operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

/// Page orientation applied when creating blank PDF pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PageOrientation {
    /// Taller than wide (`width <= height` for standard presets).
    #[default]
    Portrait,
    /// Wider than tall (swaps preset width and height).
    Landscape,
}

/// Optional background ruling or dot pattern drawn on blank pages.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum PagePattern {
    /// Solid background only, with no ruling lines or dots.
    #[default]
    Plain,
    /// Horizontal ruled notebook lines.
    Ruled {
        /// Vertical spacing between lines in points (default `24.0`).
        spacing_pt: f32,
        /// Line RGB color in `0.0..=1.0`.
        color_rgb: [f32; 3],
    },
    /// Orthogonal graph-paper grid lines.
    Grid {
        /// Grid cell size in points (default `18.0`).
        spacing_pt: f32,
        /// Line RGB color in `0.0..=1.0`.
        color_rgb: [f32; 3],
    },
    /// Bullet-journal dot grid.
    Dots {
        /// Dot spacing in points (default `14.17` / 5 mm).
        spacing_pt: f32,
        /// Dot RGB color in `0.0..=1.0`.
        color_rgb: [f32; 3],
    },
}

/// Configuration for [`create_blank_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct BlankPdfSpec {
    /// Target paper size preset or custom dimensions.
    pub paper: PdfPaperSize,
    /// Portrait or landscape orientation.
    pub orientation: PageOrientation,
    /// Number of pages to generate (`>= 1`).
    pub page_count: usize,
    /// Solid page background RGB fill in `0.0..=1.0` (white `[1.0, 1.0, 1.0]` by default).
    pub background_rgb: [f32; 3],
    /// Optional notebook/graph/dot ruling pattern.
    pub pattern: PagePattern,
}

impl Default for BlankPdfSpec {
    fn default() -> Self {
        Self {
            paper: PdfPaperSize::A4,
            orientation: PageOrientation::Portrait,
            page_count: 1,
            background_rgb: [1.0, 1.0, 1.0],
            pattern: PagePattern::Plain,
        }
    }
}

/// Creates a clean, standards-compliant blank PDF document with optional solid background color
/// and ruled, grid, or dot-grid stationery patterns.
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidOperation`] if `spec.page_count` is `0` or dimensions are invalid.
pub fn create_blank_pdf(spec: BlankPdfSpec) -> Result<Vec<u8>> {
    if spec.page_count == 0 {
        return Err(PdfDocError::InvalidOperation(
            "create_blank_pdf requires at least one page".into(),
        ));
    }
    let (raw_w, raw_h) = spec.paper.dimensions_or_a4();
    let (width, height) = match spec.orientation {
        PageOrientation::Portrait => (raw_w, raw_h),
        PageOrientation::Landscape => (raw_h, raw_w),
    };
    if !width.is_finite() || !height.is_finite() || width < 36.0 || height < 36.0 {
        return Err(PdfDocError::InvalidOperation(
            "page dimensions must be finite and at least 36 pt".into(),
        ));
    }

    let content_ops = build_blank_page_ops(width, height, spec.background_rgb, spec.pattern);

    let mut writer = RawPdfWriter::new();
    let catalog_id = writer.alloc();
    let pages_id = writer.alloc();
    // Share a single compressed content stream across all identical blank pages for compact output.
    let shared_content_id = if content_ops.is_empty() {
        None
    } else {
        let cid = writer.alloc();
        writer.set_val(
            cid,
            &make_stream(
                BTreeMap::new(),
                content_ops.as_bytes(),
                StreamEncoding::Flate(Compression::default()),
            )?,
        );
        Some(cid)
    };

    let mut page_ids = Vec::with_capacity(spec.page_count);
    for _ in 0..spec.page_count {
        let page_id = writer.alloc();
        let mut page_dict = BTreeMap::new();
        page_dict.insert("Type".into(), PdfVal::Name("Page".into()));
        page_dict.insert("Parent".into(), PdfVal::Ref(pages_id, 0));
        page_dict.insert("MediaBox".into(), rect_val([0.0, 0.0, width, height]));
        page_dict.insert("Resources".into(), PdfVal::Dict(BTreeMap::new()));
        if let Some(cid) = shared_content_id {
            page_dict.insert("Contents".into(), PdfVal::Ref(cid, 0));
        }
        writer.set_val(page_id, &PdfVal::Dict(page_dict));
        page_ids.push(page_id);
    }

    let mut pages_dict = BTreeMap::new();
    pages_dict.insert("Type".into(), PdfVal::Name("Pages".into()));
    pages_dict.insert(
        "Kids".into(),
        PdfVal::Array(page_ids.iter().map(|&id| PdfVal::Ref(id, 0)).collect()),
    );
    pages_dict.insert("Count".into(), PdfVal::Int(page_ids.len() as i64));
    writer.set_val(pages_id, &PdfVal::Dict(pages_dict));

    let mut catalog = BTreeMap::new();
    catalog.insert("Type".into(), PdfVal::Name("Catalog".into()));
    catalog.insert("Pages".into(), PdfVal::Ref(pages_id, 0));
    writer.set_val(catalog_id, &PdfVal::Dict(catalog));

    Ok(writer.finish(catalog_id, None))
}

fn build_blank_page_ops(
    width: f32,
    height: f32,
    background_rgb: [f32; 3],
    pattern: PagePattern,
) -> String {
    let [r, g, b] = background_rgb.map(|c| c.clamp(0.0, 1.0));
    let mut ops = String::new();
    let is_pure_white = (r - 1.0).abs() < 1e-4 && (g - 1.0).abs() < 1e-4 && (b - 1.0).abs() < 1e-4;
    if !is_pure_white {
        let _ = writeln!(
            ops,
            "q {} {} {} rg 0 0 {} {} re f Q",
            fmt_f32(r),
            fmt_f32(g),
            fmt_f32(b),
            fmt_f32(width),
            fmt_f32(height),
        );
    }
    match pattern {
        PagePattern::Plain => {}
        PagePattern::Ruled {
            spacing_pt,
            color_rgb,
        } => {
            let step = spacing_pt.clamp(6.0, 200.0);
            let [lr, lg, lb] = color_rgb.map(|c| c.clamp(0.0, 1.0));
            let margin_x = (width * 0.06).clamp(18.0, 48.0);
            let margin_top = (height * 0.08).clamp(24.0, 72.0);
            let margin_bottom = (height * 0.06).clamp(18.0, 48.0);
            let _ = writeln!(
                ops,
                "q 0.5 w {} {} {} RG",
                fmt_f32(lr),
                fmt_f32(lg),
                fmt_f32(lb)
            );
            let mut y = height - margin_top;
            while y >= margin_bottom {
                let _ = writeln!(
                    ops,
                    "{} {} m {} {} l",
                    fmt_f32(margin_x),
                    fmt_f32(y),
                    fmt_f32(width - margin_x),
                    fmt_f32(y)
                );
                y -= step;
            }
            ops.push_str("S Q\n");
        }
        PagePattern::Grid {
            spacing_pt,
            color_rgb,
        } => {
            let step = spacing_pt.clamp(6.0, 200.0);
            let [lr, lg, lb] = color_rgb.map(|c| c.clamp(0.0, 1.0));
            let margin = 18.0_f32.min(width * 0.1).min(height * 0.1);
            let _ = writeln!(
                ops,
                "q 0.4 w {} {} {} RG",
                fmt_f32(lr),
                fmt_f32(lg),
                fmt_f32(lb)
            );
            let mut x = margin;
            while x <= width - margin + 0.01 {
                let _ = writeln!(
                    ops,
                    "{} {} m {} {} l",
                    fmt_f32(x),
                    fmt_f32(margin),
                    fmt_f32(x),
                    fmt_f32(height - margin)
                );
                x += step;
            }
            let mut y = margin;
            while y <= height - margin + 0.01 {
                let _ = writeln!(
                    ops,
                    "{} {} m {} {} l",
                    fmt_f32(margin),
                    fmt_f32(y),
                    fmt_f32(width - margin),
                    fmt_f32(y)
                );
                y += step;
            }
            ops.push_str("S Q\n");
        }
        PagePattern::Dots {
            spacing_pt,
            color_rgb,
        } => {
            let step = spacing_pt.clamp(6.0, 200.0);
            let [dr, dg, db] = color_rgb.map(|c| c.clamp(0.0, 1.0));
            let margin = 24.0_f32.min(width * 0.1).min(height * 0.1);
            let dot_size = 1.2_f32;
            let half = dot_size * 0.5;
            let _ = writeln!(ops, "q {} {} {} rg", fmt_f32(dr), fmt_f32(dg), fmt_f32(db));
            let mut y = margin;
            while y <= height - margin + 0.01 {
                let mut x = margin;
                while x <= width - margin + 0.01 {
                    let _ = writeln!(
                        ops,
                        "{} {} {} {} re",
                        fmt_f32(x - half),
                        fmt_f32(y - half),
                        fmt_f32(dot_size),
                        fmt_f32(dot_size)
                    );
                    x += step;
                }
                y += step;
            }
            ops.push_str("f Q\n");
        }
    }
    ops
}

const DEFAULT_DOCUMENT_CSS: &str = r#"
body {
    font-family: "Segoe UI", "Helvetica Neue", Helvetica, Arial, sans-serif;
    font-size: 11pt;
    line-height: 1.5;
    color: #111827;
}
h1 {
    font-size: 1.65em;
    margin: 0 0 12pt 0;
    padding-bottom: 4pt;
    border-bottom: 1pt solid #d1d5db;
}
h2 {
    font-size: 1.3em;
    margin: 14pt 0 6pt 0;
}
h3 {
    font-size: 1.12em;
    margin: 11pt 0 4pt 0;
}
p {
    margin: 0 0 8pt 0;
    overflow-wrap: break-word;
}
pre, code {
    font-family: "Consolas", "Courier New", monospace;
    font-size: 0.92em;
}
pre {
    background-color: #f3f4f6;
    border: 0.5pt solid #d1d5db;
    padding: 8pt;
    white-space: pre-wrap;
}
table {
    border-collapse: collapse;
    width: 100%;
    margin: 8pt 0;
}
th, td {
    border: 0.5pt solid #d1d5db;
    padding: 4pt 6pt;
    text-align: left;
}
"#;

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Converts plain text (with an optional heading `title`) into a paginated PDF using MuPDF's
/// Story layout engine sized to `paper`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if MuPDF fails to lay out or serialize the PDF.
pub fn create_pdf_from_text(title: &str, text: &str, paper: PdfPaperSize) -> Result<Vec<u8>> {
    let mut body = String::new();
    let trimmed_title = title.trim();
    if !trimmed_title.is_empty() {
        let _ = writeln!(body, "<h1>{}</h1>", html_escape(trimmed_title));
    }
    let normalized = text.replace("\r\n", "\n");
    let mut wrote_any = false;
    for para in normalized.split("\n\n") {
        let para_trimmed = para.trim();
        if para_trimmed.is_empty() {
            continue;
        }
        wrote_any = true;
        body.push_str("<p>");
        for (i, line) in para_trimmed.lines().enumerate() {
            if i > 0 {
                body.push_str("<br/>");
            }
            body.push_str(&html_escape(line));
        }
        body.push_str("</p>\n");
    }
    if !wrote_any && trimmed_title.is_empty() {
        body.push_str("<p>&nbsp;</p>");
    }
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head><body>{body}</body></html>"
    );
    create_pdf_from_html(&html, paper)
}

/// Converts an HTML document or fragment into a paginated PDF using MuPDF's Story layout engine
/// sized to `paper`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `html` contains an interior NUL or MuPDF fails to lay out the PDF.
pub fn create_pdf_from_html(html: &str, paper: PdfPaperSize) -> Result<Vec<u8>> {
    let (page_w, page_h) = paper.dimensions_or_a4();
    let trimmed = html.trim();
    let full_html = if trimmed.is_empty() {
        "<!DOCTYPE html><html><body><p>&nbsp;</p></body></html>".to_owned()
    } else if trimmed.to_ascii_lowercase().contains("<html") {
        trimmed.to_owned()
    } else {
        format!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head><body>{trimmed}</body></html>"
        )
    };
    html_to_paged_pdf(
        &full_html,
        DEFAULT_DOCUMENT_CSS,
        page_w,
        page_h,
        11.0,
        false,
    )
    .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))
}

/// Converts a single file (PDF, image, Markdown, HTML, or plain text) into PDF bytes.
pub(crate) fn file_to_pdf_bytes(path: &Path, paper: PdfPaperSize) -> Result<Vec<u8>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let raw = read_file_bytes(path)?;
    match ext.as_str() {
        "pdf" => Ok(raw),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp" | "ppm" => {
            let hint = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image.png")
                .to_owned();
            let input = ImageInput::Encoded {
                dpi: 150.0,
                filename_hint: hint,
                bytes: raw,
            };
            images_to_pdf(&[input], paper, 18.0)
        }
        "md" | "markdown" | "mkd" | "mdown" => {
            let md = String::from_utf8_lossy(&raw);
            let html = markdown_to_html(&md);
            create_pdf_from_html(&html, paper)
        }
        "html" | "htm" => {
            let html = String::from_utf8_lossy(&raw);
            create_pdf_from_html(&html, paper)
        }
        other if is_mupdf_ebook_or_doc_ext(other) => {
            let options = EbookPdfOptions {
                paper,
                ..EbookPdfOptions::default()
            };
            let (pdf_bytes, _report) = convert_ebook_bytes_to_pdf(&raw, other, &options)?;
            Ok(pdf_bytes)
        }
        _ => {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Document");
            let text = String::from_utf8_lossy(&raw);
            create_pdf_from_text(title, &text, paper)
        }
    }
}

/// Converts and merges mixed source files (PDFs, images, Markdown, HTML, and plain text) into a
/// single PDF with per-file outline bookmarks.
///
/// # Errors
///
/// Returns [`PdfDocError`] if `paths` is empty or any file cannot be read, converted, or merged.
pub fn create_pdf_from_files(paths: &[PathBuf], paper: PdfPaperSize) -> Result<Vec<u8>> {
    if paths.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "create_pdf_from_files requires at least one input path".into(),
        ));
    }
    let mut sources = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = file_to_pdf_bytes(path, paper)?;
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("File")
            .to_owned();
        sources.push(MergeSource {
            title,
            bytes,
            page_indices: None,
        });
    }
    merge_pdfs(&sources, OutlineSynthesis::PerFile)
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::Document;

    use super::*;

    #[test]
    fn blank_pdf_supports_presets_orientation_background_and_patterns() {
        let pdf = create_blank_pdf(BlankPdfSpec {
            paper: PdfPaperSize::Letter,
            orientation: PageOrientation::Landscape,
            page_count: 3,
            background_rgb: [0.98, 0.96, 0.90],
            pattern: PagePattern::Grid {
                spacing_pt: 20.0,
                color_rgb: [0.8, 0.85, 0.92],
            },
        })
        .expect("create blank");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open blank");
        assert_eq!(doc.page_count().expect("count"), 3);
        let bounds = doc.load_page(0).expect("p0").bounds().expect("bounds");
        assert!((bounds.width() - 792.0).abs() < 0.5);
        assert!((bounds.height() - 612.0).abs() < 0.5);

        let ruled = create_blank_pdf(BlankPdfSpec {
            paper: PdfPaperSize::Legal,
            pattern: PagePattern::Ruled {
                spacing_pt: 24.0,
                color_rgb: [0.7, 0.8, 0.9],
            },
            ..BlankPdfSpec::default()
        })
        .expect("ruled");
        let rdoc = Document::from_bytes(&ruled, "application/pdf").expect("open ruled");
        assert_eq!(rdoc.page_count().expect("c"), 1);

        let dots = create_blank_pdf(BlankPdfSpec {
            paper: PdfPaperSize::A3,
            pattern: PagePattern::Dots {
                spacing_pt: 18.0,
                color_rgb: [0.6, 0.6, 0.6],
            },
            ..BlankPdfSpec::default()
        })
        .expect("dots");
        let ddoc = Document::from_bytes(&dots, "application/pdf").expect("open dots");
        let db = ddoc.load_page(0).expect("p0").bounds().expect("b");
        assert!((db.width() - 841.89).abs() < 0.5);
    }

    #[test]
    fn create_from_text_html_and_mixed_files_including_zlib_corpus() {
        let txt_pdf = create_pdf_from_text(
            "Quarterly Summary",
            "First paragraph line one.\nFirst paragraph line two.\n\nSecond paragraph.",
            PdfPaperSize::Letter,
        )
        .expect("from text");
        let tdoc = Document::from_bytes(&txt_pdf, "application/pdf").expect("open txt pdf");
        let t0 = tdoc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("st")
            .text()
            .expect("t");
        assert!(t0.contains("Quarterly Summary"));
        assert!(t0.contains("Second paragraph"));

        let html_pdf = create_pdf_from_html(
            "<h1>HTML Title</h1><p>Hello <b>EcclesiaPDF</b>!</p>",
            PdfPaperSize::A4,
        )
        .expect("from html");
        let hdoc = Document::from_bytes(&html_pdf, "application/pdf").expect("open html pdf");
        let h0 = hdoc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("st")
            .text()
            .expect("t");
        assert!(h0.contains("HTML Title"));

        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let tmp_txt =
            std::env::temp_dir().join(format!("ecclesia-create-mixed-{}.txt", std::process::id()));
        std::fs::write(&tmp_txt, "Mixed text note for combined PDF.").expect("write tmp txt");

        let combined = create_pdf_from_files(
            &[
                corpus.join("formats.png"),
                tmp_txt.clone(),
                corpus.join("formats.md"),
                corpus.join("zlib-manual.pdf"),
            ],
            PdfPaperSize::A4,
        )
        .expect("create_pdf_from_files");
        let _ = std::fs::remove_file(&tmp_txt);

        let cdoc = Document::from_bytes(&combined, "application/pdf").expect("open combined");
        let zlib_pages = Document::open(corpus.join("zlib-manual.pdf"))
            .expect("zlib")
            .page_count()
            .expect("zc");
        assert!(cdoc.page_count().expect("cc") >= zlib_pages + 3);
        let outline = cdoc.outline().expect("outline");
        assert_eq!(outline.len(), 4);
    }
}
