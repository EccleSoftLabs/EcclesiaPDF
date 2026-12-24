//! Batch Images <-> PDF conversion and PDF -> structured Markdown & OOXML `.docx` export
//! (plan O.9, O.10).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

use ecclesia_mupdf::{Background, Document, Matrix, TextLayout};
use flate2::Compression;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::page_ops::pdf_doc::{
    PdfDocError, PdfVal, RawPdfWriter, StreamEncoding, fmt_f32, make_stream, read_file_bytes,
    rect_val, write_file_atomically,
};

/// Result alias for document export and conversion operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

/// Paper size target when converting images to PDF (plan O.9).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum PdfPaperSize {
    /// Fit each page to the image's exact DPI dimensions (`72.0 * px / dpi`).
    #[default]
    FitToImage,
    /// US Letter (`612 x 792 pt`).
    Letter,
    /// US Legal (`612 x 1008 pt`).
    Legal,
    /// ISO A4 (`595.28 x 841.89 pt`).
    A4,
    /// ISO A3 (`841.89 x 1190.55 pt`).
    A3,
    /// Custom size in points `(width_pt, height_pt)`.
    Custom {
        /// Page width in points.
        width_pt: f32,
        /// Page height in points.
        height_pt: f32,
    },
}

impl PdfPaperSize {
    /// Returns explicit `(width_pt, height_pt)` dimensions in PDF points, or `None` for
    /// [`Self::FitToImage`].
    #[must_use]
    pub const fn dimensions_pt(self) -> Option<(f32, f32)> {
        match self {
            Self::FitToImage => None,
            Self::Letter => Some((612.0, 792.0)),
            Self::Legal => Some((612.0, 1008.0)),
            Self::A4 => Some((595.28, 841.89)),
            Self::A3 => Some((841.89, 1190.55)),
            Self::Custom {
                width_pt,
                height_pt,
            } => Some((width_pt, height_pt)),
        }
    }

    /// Returns explicit `(width_pt, height_pt)` dimensions, defaulting [`Self::FitToImage`] to
    /// ISO A4 (`595.28 x 841.89 pt`).
    #[must_use]
    pub fn dimensions_or_a4(self) -> (f32, f32) {
        let (w, h) = self.dimensions_pt().unwrap_or((595.28, 841.89));
        (w.max(36.0), h.max(36.0))
    }
}

/// Input image for [`images_to_pdf`] (plan O.9).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ImageInput {
    /// Raw JPEG bytes (`/DCTDecode`).
    Jpeg {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Horizontal/vertical DPI used for [`PdfPaperSize::FitToImage`].
        dpi: f32,
        /// JPEG file bytes.
        bytes: Vec<u8>,
    },
    /// Uncompressed 8-bit RGB pixel buffer.
    Rgb8 {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// DPI used for [`PdfPaperSize::FitToImage`].
        dpi: f32,
        /// Interleaved RGB bytes (`width * height * 3`).
        samples: Vec<u8>,
    },
    /// Uncompressed 8-bit RGBA pixel buffer.
    Rgba8 {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// DPI used for [`PdfPaperSize::FitToImage`].
        dpi: f32,
        /// Interleaved RGBA bytes (`width * height * 4`).
        samples: Vec<u8>,
    },
    /// Encoded image bytes (PNG, GIF, BMP, TIFF, WebP, etc.) decoded via MuPDF on demand.
    Encoded {
        /// DPI used for [`PdfPaperSize::FitToImage`].
        dpi: f32,
        /// File name hint (e.g. `"photo.png"`).
        filename_hint: String,
        /// Raw image file bytes.
        bytes: Vec<u8>,
    },
}

/// Output raster image format for [`pdf_to_images`] (plan O.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum RasterFormat {
    /// Lossless PNG.
    #[default]
    Png,
    /// Portable Pixmap (P6 binary RGB) for fast zero-overhead raw raster pipelines.
    Ppm,
    /// Uncompressed 24-bit RGB Baseline TIFF 6.0.
    Tiff,
}

/// Page selection for batch PDF-to-image conversion (plan O.9).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ExportPageRange {
    /// Every page in the document.
    #[default]
    All,
    /// Specific zero-based page indices.
    Pages(Vec<usize>),
}

/// Options controlling [`pdf_to_images`] (plan O.9).
#[derive(Debug, Clone, PartialEq)]
pub struct RasterExportOptions {
    /// Target rasterization DPI (default `150.0`).
    pub dpi: f32,
    /// Output image format.
    pub format: RasterFormat,
    /// Pages to export.
    pub pages: ExportPageRange,
}

impl Default for RasterExportOptions {
    fn default() -> Self {
        Self {
            dpi: 150.0,
            format: RasterFormat::Png,
            pages: ExportPageRange::All,
        }
    }
}

/// One exported page image produced by [`pdf_to_images`] (plan O.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedPageImage {
    /// Zero-based source page index.
    pub page_index: usize,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Output format.
    pub format: RasterFormat,
    /// Encoded image bytes.
    pub bytes: Vec<u8>,
}

/// Natural-sorts file paths so numeric segments compare numerically (`img2.png` < `img10.png`)
/// (plan O.9).
#[must_use]
pub fn natural_sort_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = paths.to_vec();
    out.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    out
}

/// Compares two strings using natural numeric ordering.
#[must_use]
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.char_indices().peekable();
    let mut bi = b.char_indices().peekable();
    while let (Some(&(ap, ac)), Some(&(bp, bc))) = (ai.peek(), bi.peek()) {
        if ac.is_ascii_digit() && bc.is_ascii_digit() {
            let mut a_end = ap;
            while let Some(&(p, c)) = ai.peek() {
                if c.is_ascii_digit() {
                    a_end = p + c.len_utf8();
                    ai.next();
                } else {
                    break;
                }
            }
            let mut b_end = bp;
            while let Some(&(p, c)) = bi.peek() {
                if c.is_ascii_digit() {
                    b_end = p + c.len_utf8();
                    bi.next();
                } else {
                    break;
                }
            }
            let a_num = a[ap..a_end].trim_start_matches('0');
            let b_num = b[bp..b_end].trim_start_matches('0');
            let cmp = a_num
                .len()
                .cmp(&b_num.len())
                .then_with(|| a_num.cmp(b_num))
                .then_with(|| (a_end - ap).cmp(&(b_end - bp)));
            if cmp != Ordering::Equal {
                return cmp;
            }
        } else {
            let cmp = ac
                .to_ascii_lowercase()
                .cmp(&bc.to_ascii_lowercase())
                .then_with(|| ac.cmp(&bc));
            if cmp != Ordering::Equal {
                return cmp;
            }
            ai.next();
            bi.next();
        }
    }
    a.len().cmp(&b.len())
}

/// Converts `images` into a single multi-page PDF sized by `paper` and `margin_pt` (plan O.9).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `images` is empty or an image cannot be decoded/encoded.
pub fn images_to_pdf(
    images: &[ImageInput],
    paper: PdfPaperSize,
    margin_pt: f32,
) -> Result<Vec<u8>> {
    if images.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "images_to_pdf requires at least one image".into(),
        ));
    }
    let mut writer = RawPdfWriter::new();
    let catalog_id = writer.alloc();
    let pages_id = writer.alloc();
    let mut page_ids = Vec::with_capacity(images.len());
    let margin = margin_pt.max(0.0);

    for img in images {
        let (w_px, h_px, dpi, xobj_id) = write_image_xobject(&mut writer, img)?;
        let dpi = dpi.max(1.0);
        let img_w_pt = (w_px as f32 / dpi) * 72.0;
        let img_h_pt = (h_px as f32 / dpi) * 72.0;
        let (page_w, page_h) = match paper {
            PdfPaperSize::FitToImage => (img_w_pt + margin * 2.0, img_h_pt + margin * 2.0),
            PdfPaperSize::Letter => (612.0, 792.0),
            PdfPaperSize::Legal => (612.0, 1008.0),
            PdfPaperSize::A4 => (595.28, 841.89),
            PdfPaperSize::A3 => (841.89, 1190.55),
            PdfPaperSize::Custom {
                width_pt,
                height_pt,
            } => (width_pt.max(1.0), height_pt.max(1.0)),
        };
        let avail_w = (page_w - margin * 2.0).max(1.0);
        let avail_h = (page_h - margin * 2.0).max(1.0);
        let scale = (avail_w / img_w_pt.max(1.0)).min(avail_h / img_h_pt.max(1.0));
        let drawn_w = img_w_pt * scale;
        let drawn_h = img_h_pt * scale;
        let tx = (page_w - drawn_w) * 0.5;
        let ty = (page_h - drawn_h) * 0.5;

        let content = format!(
            "q\n{} 0 0 {} {} {} cm\n/Im0 Do\nQ\n",
            fmt_f32(drawn_w),
            fmt_f32(drawn_h),
            fmt_f32(tx),
            fmt_f32(ty)
        );
        let content_id = writer.alloc();
        writer.set_val(
            content_id,
            &make_stream(
                BTreeMap::new(),
                content.as_bytes(),
                StreamEncoding::Flate(Compression::default()),
            )?,
        );

        let mut xobj_map = BTreeMap::new();
        xobj_map.insert("Im0".into(), PdfVal::Ref(xobj_id, 0));
        let mut res = BTreeMap::new();
        res.insert("XObject".into(), PdfVal::Dict(xobj_map));

        let page_id = writer.alloc();
        let mut page_dict = BTreeMap::new();
        page_dict.insert("Type".into(), PdfVal::Name("Page".into()));
        page_dict.insert("Parent".into(), PdfVal::Ref(pages_id, 0));
        page_dict.insert("MediaBox".into(), rect_val([0.0, 0.0, page_w, page_h]));
        page_dict.insert("Contents".into(), PdfVal::Ref(content_id, 0));
        page_dict.insert("Resources".into(), PdfVal::Dict(res));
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

fn write_image_xobject(
    writer: &mut RawPdfWriter,
    img: &ImageInput,
) -> Result<(u32, u32, f32, u32)> {
    match img {
        ImageInput::Jpeg {
            width,
            height,
            dpi,
            bytes,
        } => {
            let xobj_id = writer.alloc();
            let mut dict = BTreeMap::new();
            dict.insert("Type".into(), PdfVal::Name("XObject".into()));
            dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
            dict.insert("Width".into(), PdfVal::Int(i64::from(*width)));
            dict.insert("Height".into(), PdfVal::Int(i64::from(*height)));
            dict.insert("ColorSpace".into(), PdfVal::Name("DeviceRGB".into()));
            dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
            dict.insert("Filter".into(), PdfVal::Name("DCTDecode".into()));
            let stm = make_stream(dict, bytes, StreamEncoding::Raw)?;
            writer.set_val(xobj_id, &stm);
            Ok((*width, *height, *dpi, xobj_id))
        }
        ImageInput::Rgb8 {
            width,
            height,
            dpi,
            samples,
        } => {
            let expected = (*width as usize) * (*height as usize) * 3;
            if samples.len() != expected {
                return Err(PdfDocError::InvalidOperation(format!(
                    "expected {expected} RGB bytes, got {}",
                    samples.len()
                )));
            }
            let xobj_id = writer.alloc();
            let mut dict = BTreeMap::new();
            dict.insert("Type".into(), PdfVal::Name("XObject".into()));
            dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
            dict.insert("Width".into(), PdfVal::Int(i64::from(*width)));
            dict.insert("Height".into(), PdfVal::Int(i64::from(*height)));
            dict.insert("ColorSpace".into(), PdfVal::Name("DeviceRGB".into()));
            dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
            let stm = make_stream(dict, samples, StreamEncoding::Flate(Compression::default()))?;
            writer.set_val(xobj_id, &stm);
            Ok((*width, *height, *dpi, xobj_id))
        }
        ImageInput::Rgba8 {
            width,
            height,
            dpi,
            samples,
        } => {
            let pixels = (*width as usize) * (*height as usize);
            if samples.len() != pixels * 4 {
                return Err(PdfDocError::InvalidOperation(format!(
                    "expected {} RGBA bytes, got {}",
                    pixels * 4,
                    samples.len()
                )));
            }
            let mut rgb = Vec::with_capacity(pixels * 3);
            let mut alpha = Vec::with_capacity(pixels);
            for px in samples.as_chunks::<4>().0 {
                rgb.extend_from_slice(&px[..3]);
                alpha.push(px[3]);
            }
            let smask_id = writer.alloc();
            let mut smask_dict = BTreeMap::new();
            smask_dict.insert("Type".into(), PdfVal::Name("XObject".into()));
            smask_dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
            smask_dict.insert("Width".into(), PdfVal::Int(i64::from(*width)));
            smask_dict.insert("Height".into(), PdfVal::Int(i64::from(*height)));
            smask_dict.insert("ColorSpace".into(), PdfVal::Name("DeviceGray".into()));
            smask_dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
            writer.set_val(
                smask_id,
                &make_stream(
                    smask_dict,
                    &alpha,
                    StreamEncoding::Flate(Compression::default()),
                )?,
            );

            let xobj_id = writer.alloc();
            let mut dict = BTreeMap::new();
            dict.insert("Type".into(), PdfVal::Name("XObject".into()));
            dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
            dict.insert("Width".into(), PdfVal::Int(i64::from(*width)));
            dict.insert("Height".into(), PdfVal::Int(i64::from(*height)));
            dict.insert("ColorSpace".into(), PdfVal::Name("DeviceRGB".into()));
            dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
            dict.insert("SMask".into(), PdfVal::Ref(smask_id, 0));
            writer.set_val(
                xobj_id,
                &make_stream(dict, &rgb, StreamEncoding::Flate(Compression::default()))?,
            );
            Ok((*width, *height, *dpi, xobj_id))
        }
        ImageInput::Encoded {
            dpi,
            filename_hint,
            bytes,
        } => {
            let doc = Document::from_bytes(bytes, filename_hint)
                .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
            let page = doc
                .load_page(0)
                .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
            let pix = page
                .render(&Matrix::IDENTITY, Background::White)
                .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
            let w = pix.width();
            let h = pix.height();
            let samples = pix.samples();
            let comp = pix.components();
            let stride = pix.stride();
            let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
            for y in 0..h as usize {
                let row = &samples[y * stride..y * stride + (w as usize) * comp];
                for px in row.chunks_exact(comp) {
                    rgb.extend_from_slice(&px[..3]);
                }
            }
            write_image_xobject(
                writer,
                &ImageInput::Rgb8 {
                    width: w,
                    height: h,
                    dpi: *dpi,
                    samples: rgb,
                },
            )
        }
    }
}

/// Renders PDF pages into PNG or PPM raster images at the configured DPI (plan O.9).
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be opened or rendered, or a page index is out of range.
pub fn pdf_to_images(
    pdf_bytes: &[u8],
    options: &RasterExportOptions,
) -> Result<Vec<ExportedPageImage>> {
    let doc = Document::from_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let indices: Vec<usize> = match &options.pages {
        ExportPageRange::All => (0..count).collect(),
        ExportPageRange::Pages(list) => {
            for &idx in list {
                if idx >= count {
                    return Err(PdfDocError::OutOfRange(format!(
                        "page {idx} out of range (count {count})"
                    )));
                }
            }
            list.clone()
        }
    };
    let scale = (options.dpi / 72.0).max(0.1);
    let ctm = Matrix::scale(scale, scale);

    let mut out = Vec::with_capacity(indices.len());
    for page_index in indices {
        let page = doc
            .load_page(page_index)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let pix = page
            .render(&ctm, Background::White)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let width = pix.width();
        let height = pix.height();
        let bytes = match options.format {
            RasterFormat::Png => pix
                .to_png()
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?,
            RasterFormat::Ppm => {
                let mut buf = format!("P6\n{width} {height}\n255\n").into_bytes();
                let stride = pix.stride();
                let comp = pix.components();
                let samples = pix.samples();
                for y in 0..height as usize {
                    let row = &samples[y * stride..y * stride + (width as usize) * comp];
                    for px in row.chunks_exact(comp) {
                        buf.extend_from_slice(&px[..3]);
                    }
                }
                buf
            }
            RasterFormat::Tiff => {
                let stride = pix.stride();
                let comp = pix.components();
                let samples = pix.samples();
                let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
                for y in 0..height as usize {
                    let row = &samples[y * stride..y * stride + (width as usize) * comp];
                    for px in row.chunks_exact(comp) {
                        rgb.extend_from_slice(&px[..3]);
                    }
                }
                encode_rgb_tiff(width, height, options.dpi.max(1.0), &rgb)
            }
        };
        out.push(ExportedPageImage {
            page_index,
            width,
            height,
            format: options.format,
            bytes,
        });
    }
    Ok(out)
}

/// Loads all files from a directory sorted with [`natural_sort_paths`] and filters by common image
/// extensions.
#[must_use]
pub fn collect_sorted_image_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let filtered: Vec<PathBuf> = paths.iter().filter(|p| is_image_ext(p)).cloned().collect();
    natural_sort_paths(&filtered)
}

fn is_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp" | "ppm"
            )
        })
}

// ---------------------------------------------------------------------------
// O.10: PDF -> Structured Markdown & Valid OOXML .docx
// ---------------------------------------------------------------------------

/// Structural element inferred from PDF page text layouts (plan O.10).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocBlock {
    /// Section heading (`level` in `1..=3`).
    Heading {
        /// Heading level.
        level: u8,
        /// Heading text.
        text: String,
    },
    /// Body paragraph.
    Paragraph(String),
    /// List item.
    ListItem {
        /// Ordered (`1.`) vs unordered (`-`).
        ordered: bool,
        /// Item text without marker.
        text: String,
    },
    /// Structured table rows.
    Table(Vec<Vec<String>>),
}

/// Whether Markdown export includes page-break comments between source pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PageBreakMarkers {
    /// Emit `<!-- page N -->` separators between pages.
    Include,
    /// Omit page markers.
    #[default]
    Omit,
}

/// Options for [`pdf_to_markdown`] and [`pdf_to_docx`] (plan O.10).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentExportOptions {
    /// Document title written as top-level heading / document header.
    pub title: String,
    /// Whether to emit page break markers in Markdown.
    pub page_breaks: PageBreakMarkers,
}

/// Extracts structured [`DocBlock`]s from MuPDF [`TextLayout`]s across pages (plan O.10).
#[must_use]
pub fn extract_structured_blocks(layouts: &[TextLayout]) -> Vec<Vec<DocBlock>> {
    let body_size = estimate_global_body_size(layouts);
    layouts
        .iter()
        .map(|layout| extract_page_blocks(layout, body_size))
        .collect()
}

fn estimate_global_body_size(layouts: &[TextLayout]) -> f32 {
    let mut sizes: Vec<f32> = layouts
        .iter()
        .flat_map(|l| l.chars.iter())
        .filter(|c| !c.c.is_whitespace() && c.size > 1.0)
        .map(|c| c.size)
        .collect();
    if sizes.is_empty() {
        return 11.0;
    }
    sizes.sort_by(f32::total_cmp);
    sizes[sizes.len() / 2]
}

fn split_table_cells(line: &str) -> Vec<String> {
    line.split("   ")
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .collect()
}

fn extract_page_blocks(layout: &TextLayout, body_size: f32) -> Vec<DocBlock> {
    let mut blocks: Vec<DocBlock> = Vec::new();
    let mut pending_table_rows: Vec<Vec<String>> = Vec::new();
    let flush_table = |blocks: &mut Vec<DocBlock>, rows: &mut Vec<Vec<String>>| {
        if rows.len() >= 2 {
            blocks.push(DocBlock::Table(std::mem::take(rows)));
        } else {
            for row in rows.drain(..) {
                blocks.push(DocBlock::Paragraph(row.join("   ")));
            }
        }
    };

    for block in &layout.blocks {
        let lines = layout.lines.get(block.lines.clone()).unwrap_or(&[]);
        if lines.is_empty() {
            continue;
        }
        let mut line_strings = Vec::with_capacity(lines.len());
        let mut size_sum = 0.0f32;
        let mut size_cnt = 0usize;
        for line in lines {
            let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
            let mut s = String::new();
            for ch in chars {
                if !ch.c.is_control() || ch.c == '\t' {
                    s.push(if ch.c == '\t' { ' ' } else { ch.c });
                }
                if !ch.c.is_whitespace() {
                    size_sum += ch.size;
                    size_cnt += 1;
                }
            }
            line_strings.push(s);
        }
        let joined = line_strings
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            continue;
        }

        let avg_size = if size_cnt > 0 {
            size_sum / size_cnt as f32
        } else {
            body_size
        };

        // Detect table rows via multi-space column gaps within a block or across adjacent single-line blocks.
        if line_strings.len() == 1 {
            let cells = split_table_cells(&line_strings[0]);
            if cells.len() >= 2 {
                pending_table_rows.push(cells);
                continue;
            }
        }
        if line_strings.len() >= 2 {
            let rows: Vec<Vec<String>> = line_strings
                .iter()
                .map(|l| split_table_cells(l))
                .filter(|cells| cells.len() >= 2)
                .collect();
            if rows.len() >= 2 && rows.len() * 2 >= line_strings.len() {
                flush_table(&mut blocks, &mut pending_table_rows);
                blocks.push(DocBlock::Table(rows));
                continue;
            }
        }
        flush_table(&mut blocks, &mut pending_table_rows);

        if let Some(rest) = joined
            .strip_prefix("• ")
            .or_else(|| joined.strip_prefix("- "))
            .or_else(|| joined.strip_prefix("* "))
        {
            blocks.push(DocBlock::ListItem {
                ordered: false,
                text: rest.trim().to_owned(),
            });
            continue;
        }
        if let Some((num, rest)) = joined.split_once(". ")
            && !num.is_empty()
            && num.len() <= 3
            && num.chars().all(|c| c.is_ascii_digit())
            && !rest.trim().is_empty()
        {
            blocks.push(DocBlock::ListItem {
                ordered: true,
                text: rest.trim().to_owned(),
            });
            continue;
        }

        let ratio = avg_size / body_size.max(1.0);
        if ratio >= 1.15 && joined.len() <= 140 && line_strings.len() <= 3 {
            let level = if ratio >= 1.5 {
                1
            } else if ratio >= 1.3 {
                2
            } else {
                3
            };
            blocks.push(DocBlock::Heading {
                level,
                text: joined,
            });
        } else {
            blocks.push(DocBlock::Paragraph(joined));
        }
    }
    flush_table(&mut blocks, &mut pending_table_rows);
    blocks
}

/// Converts raw PDF bytes into structured GitHub-Flavored Markdown (plan O.10).
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidPdf`] if MuPDF cannot read the PDF.
pub fn pdf_to_markdown(pdf_bytes: &[u8], options: &DocumentExportOptions) -> Result<String> {
    let layouts = extract_pdf_layouts(pdf_bytes)?;
    Ok(layouts_to_markdown(&layouts, options))
}

/// Converts extracted [`TextLayout`]s into structured GitHub-Flavored Markdown (plan O.10).
#[must_use]
pub fn layouts_to_markdown(layouts: &[TextLayout], options: &DocumentExportOptions) -> String {
    let pages = extract_structured_blocks(layouts);
    blocks_to_markdown(&pages, options)
}

/// Converts structured [`DocBlock`] pages into GitHub-Flavored Markdown (plan O.10).
#[must_use]
pub fn blocks_to_markdown(pages: &[Vec<DocBlock>], options: &DocumentExportOptions) -> String {
    let mut out = String::new();
    if !options.title.trim().is_empty() {
        let _ = write!(out, "# {}\n\n", options.title.trim());
    }
    for (idx, blocks) in pages.iter().enumerate() {
        if idx > 0 && options.page_breaks == PageBreakMarkers::Include {
            let _ = write!(out, "<!-- page {} -->\n\n", idx + 1);
        }
        let mut ord_counter = 1usize;
        for blk in blocks {
            match blk {
                DocBlock::Heading { level, text } => {
                    ord_counter = 1;
                    for _ in 0..(*level).clamp(1, 3) {
                        out.push('#');
                    }
                    let _ = write!(out, " {text}\n\n");
                }
                DocBlock::Paragraph(text) => {
                    ord_counter = 1;
                    let _ = write!(out, "{text}\n\n");
                }
                DocBlock::ListItem { ordered, text } => {
                    if *ordered {
                        let _ = writeln!(out, "{ord_counter}. {text}");
                        ord_counter += 1;
                    } else {
                        ord_counter = 1;
                        let _ = writeln!(out, "- {text}");
                    }
                }
                DocBlock::Table(rows) => {
                    ord_counter = 1;
                    if let Some(header) = rows.first() {
                        let cols = rows.iter().map(Vec::len).max().unwrap_or(header.len());
                        write_md_row(&mut out, header, cols);
                        out.push('|');
                        for _ in 0..cols {
                            out.push_str(" --- |");
                        }
                        out.push('\n');
                        for row in &rows[1..] {
                            write_md_row(&mut out, row, cols);
                        }
                        out.push('\n');
                    }
                }
            }
        }
        if !out.ends_with("\n\n") && !out.is_empty() {
            out.push('\n');
        }
    }
    out
}

fn write_md_row(out: &mut String, row: &[String], cols: usize) {
    out.push('|');
    for i in 0..cols {
        let cell = row.get(i).map_or("", String::as_str).replace('|', "\\|");
        let _ = write!(out, " {cell} |");
    }
    out.push('\n');
}

/// Converts raw PDF bytes into a valid OOXML `.docx` ZIP package (plan O.10).
///
/// # Errors
///
/// Returns [`PdfDocError`] if MuPDF cannot read the PDF or ZIP writing fails.
pub fn pdf_to_docx(pdf_bytes: &[u8], options: &DocumentExportOptions) -> Result<Vec<u8>> {
    let layouts = extract_pdf_layouts(pdf_bytes)?;
    let pages = extract_structured_blocks(&layouts);
    blocks_to_docx(&pages, options)
}

/// Converts structured [`DocBlock`] pages into a valid OOXML `.docx` ZIP package (plan O.10).
///
/// # Errors
///
/// Returns [`PdfDocError::StreamCodec`] if ZIP serialization fails.
pub fn blocks_to_docx(pages: &[Vec<DocBlock>], options: &DocumentExportOptions) -> Result<Vec<u8>> {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>",
    );
    if !options.title.trim().is_empty() {
        let _ = write!(
            xml,
            "<w:p><w:pPr><w:pStyle w:val=\"Title\"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val=\"36\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            xml_escape(options.title.trim())
        );
    }

    for blocks in pages {
        for blk in blocks {
            match blk {
                DocBlock::Heading { level, text } => {
                    let lvl = (*level).clamp(1, 3);
                    let sz = match lvl {
                        1 => 32,
                        2 => 26,
                        _ => 22,
                    };
                    let _ = write!(
                        xml,
                        "<w:p><w:pPr><w:pStyle w:val=\"Heading{lvl}\"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val=\"{sz}\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                        xml_escape(text)
                    );
                }
                DocBlock::Paragraph(text) => {
                    let _ = write!(
                        xml,
                        "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                        xml_escape(text)
                    );
                }
                DocBlock::ListItem { ordered, text } => {
                    let prefix = if *ordered { "1. " } else { "• " };
                    let _ = write!(
                        xml,
                        "<w:p><w:r><w:t xml:space=\"preserve\">{}{}</w:t></w:r></w:p>",
                        xml_escape(prefix),
                        xml_escape(text)
                    );
                }
                DocBlock::Table(rows) => {
                    xml.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/></w:tblPr>");
                    for row in rows {
                        xml.push_str("<w:tr>");
                        for cell in row {
                            let _ = write!(
                                xml,
                                "<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
                                xml_escape(cell)
                            );
                        }
                        xml.push_str("</w:tr>");
                    }
                    xml.push_str("</w:tbl>");
                }
            }
        }
    }
    xml.push_str(
        "<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/></w:sectPr></w:body></w:document>",
    );

    let styles_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
        <w:style w:type=\"paragraph\" w:styleId=\"Normal\" w:default=\"1\"><w:name w:val=\"Normal\"/></w:style>\
        <w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/></w:style>\
        <w:style w:type=\"paragraph\" w:styleId=\"Heading1\"><w:name w:val=\"heading 1\"/></w:style>\
        <w:style w:type=\"paragraph\" w:styleId=\"Heading2\"><w:name w:val=\"heading 2\"/></w:style>\
        <w:style w:type=\"paragraph\" w:styleId=\"Heading3\"><w:name w:val=\"heading 3\"/></w:style>\
        </w:styles>";

    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\
        </Types>";

    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";

    let doc_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
        </Relationships>";

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut write_entry = |name: &str, data: &str| -> Result<()> {
            zip.start_file(name, opts)
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
            zip.write_all(data.as_bytes())
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))
        };
        write_entry("[Content_Types].xml", content_types)?;
        write_entry("_rels/.rels", root_rels)?;
        write_entry("word/document.xml", &xml)?;
        write_entry("word/styles.xml", styles_xml)?;
        write_entry("word/_rels/document.xml.rels", doc_rels)?;
        zip.finish()
            .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

fn encode_rgb_tiff(width: u32, height: u32, dpi: f32, rgb: &[u8]) -> Vec<u8> {
    // Baseline TIFF 6.0 little-endian RGB24 uncompressed image.
    const TAG_COUNT: u16 = 12;
    let pixel_offset: u32 = 8;
    let strip_bytes = u32::try_from(rgb.len()).unwrap_or(u32::MAX);
    // Align IFD to an even offset per TIFF 6.0 recommendation.
    let pad = rgb.len() % 2;
    let ifd_offset = pixel_offset + strip_bytes + pad as u32;
    let extra_offset = ifd_offset + 2 + u32::from(TAG_COUNT) * 12 + 4;
    let bps_offset = extra_offset; // 6 bytes: [8, 8, 8] as u16
    let xres_offset = bps_offset + 6; // 8 bytes rational
    let yres_offset = xres_offset + 8; // 8 bytes rational

    let mut out = Vec::with_capacity((yres_offset + 8) as usize);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd_offset.to_le_bytes());
    out.extend_from_slice(rgb);
    if pad == 1 {
        out.push(0);
    }

    let push_entry = |buf: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    };
    out.extend_from_slice(&TAG_COUNT.to_le_bytes());
    push_entry(&mut out, 256, 4, 1, width); // ImageWidth (LONG)
    push_entry(&mut out, 257, 4, 1, height); // ImageLength (LONG)
    push_entry(&mut out, 258, 3, 3, bps_offset); // BitsPerSample (3x SHORT)
    push_entry(&mut out, 259, 3, 1, 1); // Compression = None
    push_entry(&mut out, 262, 3, 1, 2); // PhotometricInterpretation = RGB
    push_entry(&mut out, 273, 4, 1, pixel_offset); // StripOffsets
    push_entry(&mut out, 277, 3, 1, 3); // SamplesPerPixel = 3
    push_entry(&mut out, 278, 4, 1, height); // RowsPerStrip
    push_entry(&mut out, 279, 4, 1, strip_bytes); // StripByteCounts
    push_entry(&mut out, 282, 5, 1, xres_offset); // XResolution (RATIONAL)
    push_entry(&mut out, 283, 5, 1, yres_offset); // YResolution (RATIONAL)
    push_entry(&mut out, 296, 3, 1, 2); // ResolutionUnit = Inch
    out.extend_from_slice(&0u32.to_le_bytes()); // Next IFD = none

    // Out-of-line tag payloads.
    for bits in [8u16, 8, 8] {
        out.extend_from_slice(&bits.to_le_bytes());
    }
    let dpi_num = (dpi.clamp(1.0, 2400.0) * 100.0).round() as u32;
    let dpi_den = 100u32;
    out.extend_from_slice(&dpi_num.to_le_bytes());
    out.extend_from_slice(&dpi_den.to_le_bytes());
    out.extend_from_slice(&dpi_num.to_le_bytes());
    out.extend_from_slice(&dpi_den.to_le_bytes());
    out
}

fn resolve_export_indices(page_count: usize, range: &ExportPageRange) -> Result<Vec<usize>> {
    match range {
        ExportPageRange::All => Ok((0..page_count).collect()),
        ExportPageRange::Pages(list) => {
            if list.is_empty() {
                return Err(PdfDocError::InvalidOperation(
                    "export page range must contain at least one page".into(),
                ));
            }
            for &idx in list {
                if idx >= page_count {
                    return Err(PdfDocError::OutOfRange(format!(
                        "page {idx} out of range (count {page_count})"
                    )));
                }
            }
            Ok(list.clone())
        }
    }
}

fn extract_pdf_layouts_range(
    pdf_bytes: &[u8],
    range: &ExportPageRange,
) -> Result<(Vec<usize>, Vec<TextLayout>)> {
    let doc = Document::from_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let indices = resolve_export_indices(count, range)?;
    let mut layouts = Vec::with_capacity(indices.len());
    for &i in &indices {
        let page = doc
            .load_page(i)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let stext = page
            .text(None)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        layouts.push(stext.layout());
    }
    Ok((indices, layouts))
}

fn extract_pdf_layouts(pdf_bytes: &[u8]) -> Result<Vec<TextLayout>> {
    let (_, layouts) = extract_pdf_layouts_range(pdf_bytes, &ExportPageRange::All)?;
    Ok(layouts)
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters while preserving tabs/newlines.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            other => out.push(other),
        }
    }
    out
}

fn excel_col_name(mut col_index: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = col_index % 26;
        chars.push((b'A' + rem as u8) as char);
        if col_index < 26 {
            break;
        }
        col_index = col_index / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// Converts PDF bytes into a valid OOXML `.xlsx` workbook with one worksheet per selected page.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed, `range` is invalid, or ZIP writing fails.
pub fn pdf_bytes_to_xlsx(pdf_bytes: &[u8], range: &ExportPageRange) -> Result<Vec<u8>> {
    let (indices, layouts) = extract_pdf_layouts_range(pdf_bytes, range)?;
    let pages_blocks = extract_structured_blocks(&layouts);

    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>",
    );
    let mut wb_sheets = String::new();
    let mut wb_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
    );

    let mut sheet_xmls: Vec<(String, String)> = Vec::with_capacity(pages_blocks.len());
    for (sheet_pos, (page_idx, blocks)) in indices.iter().zip(pages_blocks.iter()).enumerate() {
        let sheet_num = sheet_pos + 1;
        let part = format!("xl/worksheets/sheet{sheet_num}.xml");
        let _ = write!(
            content_types,
            "<Override PartName=\"/{part}\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
        let sheet_name = format!("Page {}", page_idx + 1);
        let _ = write!(
            wb_sheets,
            "<sheet name=\"{sheet_name}\" sheetId=\"{sheet_num}\" r:id=\"rId{sheet_num}\"/>"
        );
        let _ = write!(
            wb_rels,
            "<Relationship Id=\"rId{sheet_num}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{sheet_num}.xml\"/>"
        );

        let mut rows: Vec<Vec<String>> = Vec::new();
        for blk in blocks {
            match blk {
                DocBlock::Heading { text, .. } => rows.push(vec![text.clone()]),
                DocBlock::Paragraph(text) => {
                    let cols = split_table_cells(text);
                    if cols.len() >= 2 {
                        rows.push(cols);
                    } else {
                        rows.push(vec![text.clone()]);
                    }
                }
                DocBlock::ListItem { text, .. } => rows.push(vec![text.clone()]),
                DocBlock::Table(table_rows) => {
                    for row in table_rows {
                        rows.push(row.clone());
                    }
                }
            }
        }
        if rows.is_empty() {
            rows.push(vec![String::new()]);
        }

        let mut sheet = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>",
        );
        for (r_idx, row) in rows.iter().enumerate() {
            let row_num = r_idx + 1;
            let _ = write!(sheet, "<row r=\"{row_num}\">");
            for (c_idx, cell) in row.iter().enumerate() {
                let col = excel_col_name(c_idx);
                let trimmed = cell.trim();
                if !trimmed.is_empty()
                    && trimmed.parse::<f64>().is_ok_and(|n| n.is_finite())
                    && !trimmed.starts_with('0')
                {
                    let _ = write!(sheet, "<c r=\"{col}{row_num}\"><v>{trimmed}</v></c>");
                } else {
                    let _ = write!(
                        sheet,
                        "<c r=\"{col}{row_num}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                        xml_escape(cell)
                    );
                }
            }
            sheet.push_str("</row>");
        }
        sheet.push_str("</sheetData></worksheet>");
        sheet_xmls.push((part, sheet));
    }
    content_types.push_str("</Types>");
    wb_rels.push_str("</Relationships>");

    let workbook_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheets>{wb_sheets}</sheets></workbook>"
    );
    let styles_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
        <fills count=\"1\"><fill><patternFill patternType=\"none\"/></fill></fills>\
        <borders count=\"1\"><border/></borders>\
        <cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
        <cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/></cellXfs>\
        </styleSheet>";
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
        </Relationships>";

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut write_entry = |name: &str, data: &[u8]| -> Result<()> {
            zip.start_file(name, opts)
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
            zip.write_all(data)
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))
        };
        write_entry("[Content_Types].xml", content_types.as_bytes())?;
        write_entry("_rels/.rels", root_rels.as_bytes())?;
        write_entry("xl/workbook.xml", workbook_xml.as_bytes())?;
        write_entry("xl/_rels/workbook.xml.rels", wb_rels.as_bytes())?;
        write_entry("xl/styles.xml", styles_xml.as_bytes())?;
        for (part, xml) in &sheet_xmls {
            write_entry(part, xml.as_bytes())?;
        }
        zip.finish()
            .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Exports `pdf_path` to a valid OOXML `.xlsx` spreadsheet at `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, parsing, converting, or writing fails.
pub fn pdf_to_xlsx(pdf_path: &Path, out_path: &Path, range: &ExportPageRange) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let xlsx = pdf_bytes_to_xlsx(&bytes, range)?;
    write_file_atomically(out_path, &xlsx)
}

/// Converts PDF bytes into a valid OOXML `.pptx` presentation with rendered page PNG slides and
/// extracted speaker notes.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be rendered, `range` is invalid, or ZIP writing fails.
pub fn pdf_bytes_to_pptx(pdf_bytes: &[u8], range: &ExportPageRange, dpi: f32) -> Result<Vec<u8>> {
    let target_dpi = dpi.clamp(36.0, 300.0);
    let doc = Document::from_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let indices = resolve_export_indices(count, range)?;
    let scale = target_dpi / 72.0;
    let ctm = Matrix::scale(scale, scale);

    // 1 PDF point = 12_700 EMUs (914_400 EMU/in / 72 pt/in).
    let mut slide_cx: i64 = 9_144_000;
    let mut slide_cy: i64 = 6_858_000;
    let mut slides_data: Vec<(Vec<u8>, String, i64, i64)> = Vec::with_capacity(indices.len());
    for (pos, &page_idx) in indices.iter().enumerate() {
        let page = doc
            .load_page(page_idx)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let bounds = page
            .bounds()
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let w_emu = ((f64::from(bounds.width().max(72.0)) * 12_700.0).round() as i64).max(914_400);
        let h_emu = ((f64::from(bounds.height().max(72.0)) * 12_700.0).round() as i64).max(914_400);
        if pos == 0 {
            slide_cx = w_emu;
            slide_cy = h_emu;
        }
        let pix = page
            .render(&ctm, Background::White)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let png = pix
            .to_png()
            .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
        let notes = page.text(None).and_then(|s| s.text()).unwrap_or_default();
        slides_data.push((png, notes, w_emu, h_emu));
    }

    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Default Extension=\"png\" ContentType=\"image/png\"/>\
         <Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>\
         <Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/>\
         <Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/>\
         <Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
    );
    let mut pres_sld_ids = String::new();
    let mut pres_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rIdMaster\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>",
    );

    for i in 1..=slides_data.len() {
        let _ = write!(
            content_types,
            "<Override PartName=\"/ppt/slides/slide{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>\
             <Override PartName=\"/ppt/notesSlides/notesSlide{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml\"/>"
        );
        let sld_id = 255 + i;
        let _ = write!(
            pres_sld_ids,
            "<p:sldId id=\"{sld_id}\" r:id=\"rIdSlide{i}\"/>"
        );
        let _ = write!(
            pres_rels,
            "<Relationship Id=\"rIdSlide{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{i}.xml\"/>"
        );
    }
    content_types.push_str("</Types>");
    pres_rels.push_str("</Relationships>");

    let presentation_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rIdMaster\"/></p:sldMasterIdLst>\
         <p:sldIdLst>{pres_sld_ids}</p:sldIdLst>\
         <p:sldSz cx=\"{slide_cx}\" cy=\"{slide_cy}\"/>\
         <p:notesSz cx=\"6858000\" cy=\"9144000\"/>\
         </p:presentation>"
    );
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/>\
        </Relationships>";
    let slide_master_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
        xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
        <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
        <p:grpSpPr/></p:spTree></p:cSld>\
        <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
        <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>\
        </p:sldMaster>";
    let slide_master_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>\
        <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/>\
        </Relationships>";
    let slide_layout_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
        xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\">\
        <p:cSld name=\"Blank\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
        <p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>";
    let slide_layout_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/>\
        </Relationships>";
    let theme_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Ecclesia\">\
        <a:themeElements>\
        <a:clrScheme name=\"Ecclesia\">\
        <a:dk1><a:srgbClr val=\"000000\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1>\
        <a:dk2><a:srgbClr val=\"1F2937\"/></a:dk2><a:lt2><a:srgbClr val=\"F3F4F6\"/></a:lt2>\
        <a:accent1><a:srgbClr val=\"2563EB\"/></a:accent1><a:accent2><a:srgbClr val=\"DC2626\"/></a:accent2>\
        <a:accent3><a:srgbClr val=\"059669\"/></a:accent3><a:accent4><a:srgbClr val=\"7C3AED\"/></a:accent4>\
        <a:accent5><a:srgbClr val=\"D97706\"/></a:accent5><a:accent6><a:srgbClr val=\"0284C7\"/></a:accent6>\
        <a:hlink><a:srgbClr val=\"2563EB\"/></a:hlink><a:folHlink><a:srgbClr val=\"7C3AED\"/></a:folHlink>\
        </a:clrScheme>\
        <a:fontScheme name=\"Ecclesia\"><a:majorFont><a:latin typeface=\"Calibri\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/></a:minorFont></a:fontScheme>\
        <a:fmtScheme name=\"Ecclesia\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme>\
        </a:themeElements></a:theme>";

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut write_entry = |name: &str, data: &[u8], opts: SimpleFileOptions| -> Result<()> {
            zip.start_file(name, opts)
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
            zip.write_all(data)
                .map_err(|e| PdfDocError::StreamCodec(e.to_string()))
        };
        write_entry("[Content_Types].xml", content_types.as_bytes(), deflated)?;
        write_entry("_rels/.rels", root_rels.as_bytes(), deflated)?;
        write_entry(
            "ppt/presentation.xml",
            presentation_xml.as_bytes(),
            deflated,
        )?;
        write_entry(
            "ppt/_rels/presentation.xml.rels",
            pres_rels.as_bytes(),
            deflated,
        )?;
        write_entry(
            "ppt/slideMasters/slideMaster1.xml",
            slide_master_xml.as_bytes(),
            deflated,
        )?;
        write_entry(
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            slide_master_rels.as_bytes(),
            deflated,
        )?;
        write_entry(
            "ppt/slideLayouts/slideLayout1.xml",
            slide_layout_xml.as_bytes(),
            deflated,
        )?;
        write_entry(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            slide_layout_rels.as_bytes(),
            deflated,
        )?;
        write_entry("ppt/theme/theme1.xml", theme_xml.as_bytes(), deflated)?;

        for (idx, (png, notes, w_emu, h_emu)) in slides_data.iter().enumerate() {
            let n = idx + 1;
            // Aspect-fit image into the presentation canvas.
            let scale_x = slide_cx as f64 / (*w_emu as f64).max(1.0);
            let scale_y = slide_cy as f64 / (*h_emu as f64).max(1.0);
            let fit = scale_x.min(scale_y);
            let img_cx = ((*w_emu as f64) * fit).round() as i64;
            let img_cy = ((*h_emu as f64) * fit).round() as i64;
            let off_x = (slide_cx - img_cx) / 2;
            let off_y = (slide_cy - img_cy) / 2;

            let slide_xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
                 xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
                 xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
                 <p:cSld><p:spTree>\
                 <p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
                 <p:grpSpPr/>\
                 <p:pic>\
                 <p:nvPicPr><p:cNvPr id=\"2\" name=\"Page {n}\"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>\
                 <p:blipFill><a:blip r:embed=\"rIdImg\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>\
                 <p:spPr><a:xfrm><a:off x=\"{off_x}\" y=\"{off_y}\"/><a:ext cx=\"{img_cx}\" cy=\"{img_cy}\"/></a:xfrm>\
                 <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>\
                 </p:pic>\
                 </p:spTree></p:cSld></p:sld>"
            );
            let slide_rels = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rIdLayout\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>\
                 <Relationship Id=\"rIdImg\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/image{n}.png\"/>\
                 <Relationship Id=\"rIdNotes\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\" Target=\"../notesSlides/notesSlide{n}.xml\"/>\
                 </Relationships>"
            );

            let mut notes_paras = String::new();
            for line in notes.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let _ = write!(
                        notes_paras,
                        "<a:p><a:r><a:t>{}</a:t></a:r></a:p>",
                        xml_escape(trimmed)
                    );
                }
            }
            if notes_paras.is_empty() {
                notes_paras.push_str("<a:p><a:endParaRPr/></a:p>");
            }
            let notes_xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <p:notes xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
                 xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
                 xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
                 <p:cSld><p:spTree>\
                 <p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
                 <p:grpSpPr/>\
                 <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Notes\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>\
                 <p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{notes_paras}</p:txBody></p:sp>\
                 </p:spTree></p:cSld></p:notes>"
            );
            let notes_rels = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rIdSlide\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"../slides/slide{n}.xml\"/>\
                 </Relationships>"
            );

            write_entry(
                &format!("ppt/slides/slide{n}.xml"),
                slide_xml.as_bytes(),
                deflated,
            )?;
            write_entry(
                &format!("ppt/slides/_rels/slide{n}.xml.rels"),
                slide_rels.as_bytes(),
                deflated,
            )?;
            write_entry(
                &format!("ppt/notesSlides/notesSlide{n}.xml"),
                notes_xml.as_bytes(),
                deflated,
            )?;
            write_entry(
                &format!("ppt/notesSlides/_rels/notesSlide{n}.xml.rels"),
                notes_rels.as_bytes(),
                deflated,
            )?;
            write_entry(&format!("ppt/media/image{n}.png"), png, stored)?;
        }
        zip.finish()
            .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
    }
    Ok(cursor.into_inner())
}

/// Exports `pdf_path` to a valid OOXML `.pptx` slide deck at `out_path` rendered at `dpi`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, rendering, ZIP encoding, or writing fails.
pub fn pdf_to_pptx(
    pdf_path: &Path,
    out_path: &Path,
    range: &ExportPageRange,
    dpi: f32,
) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let pptx = pdf_bytes_to_pptx(&bytes, range, dpi)?;
    write_file_atomically(out_path, &pptx)
}

fn rtf_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\n' => out.push_str("\\line "),
            '\r' => {}
            '\t' => out.push_str("\\tab "),
            c if c.is_ascii() => out.push(c),
            c => {
                let mut utf16 = [0u16; 2];
                for &mut unit in c.encode_utf16(&mut utf16) {
                    let signed = unit as i16;
                    let _ = write!(out, "\\u{signed}?");
                }
            }
        }
    }
    out
}

/// Converts PDF bytes into Rich Text Format (`.rtf`) preserving headings, lists, and tables.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed or `range` is out of bounds.
pub fn pdf_bytes_to_rtf(pdf_bytes: &[u8], range: &ExportPageRange) -> Result<String> {
    let (_, layouts) = extract_pdf_layouts_range(pdf_bytes, range)?;
    let pages = extract_structured_blocks(&layouts);
    let mut rtf = String::from(
        "{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fswiss Helvetica;}}\\f0\\fs22\n",
    );
    for (p_idx, blocks) in pages.iter().enumerate() {
        if p_idx > 0 {
            rtf.push_str("\\page\n");
        }
        for blk in blocks {
            match blk {
                DocBlock::Heading { level, text } => {
                    let half_pts = match level {
                        1 => 36,
                        2 => 28,
                        _ => 24,
                    };
                    let _ = writeln!(
                        rtf,
                        "\\pard\\sb200\\sa120\\b\\fs{half_pts} {}\\b0\\fs22\\par",
                        rtf_escape(text)
                    );
                }
                DocBlock::Paragraph(text) => {
                    let _ = writeln!(rtf, "\\pard\\sa120 {}\\par", rtf_escape(text));
                }
                DocBlock::ListItem { ordered, text } => {
                    let marker = if *ordered { "1. " } else { "\\bullet  " };
                    let _ = writeln!(rtf, "\\pard\\li360\\sa60 {marker}{}\\par", rtf_escape(text));
                }
                DocBlock::Table(rows) => {
                    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                    let col_w = 9000 / cols;
                    for row in rows {
                        rtf.push_str("\\trowd\\trgaph108");
                        for c in 0..cols {
                            let _ = write!(rtf, "\\cellx{}", (c + 1) * col_w);
                        }
                        rtf.push('\n');
                        for c in 0..cols {
                            let cell = row.get(c).map_or("", String::as_str);
                            let _ = write!(rtf, "\\intbl {}\\cell", rtf_escape(cell));
                        }
                        rtf.push_str("\\row\n");
                    }
                }
            }
        }
    }
    rtf.push('}');
    Ok(rtf)
}

/// Exports `pdf_path` to a Rich Text Format (`.rtf`) file at `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, parsing, converting, or writing fails.
pub fn pdf_to_rtf(pdf_path: &Path, out_path: &Path, range: &ExportPageRange) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let rtf = pdf_bytes_to_rtf(&bytes, range)?;
    write_file_atomically(out_path, rtf.as_bytes())
}

/// Converts PDF bytes into a semantic standalone HTML5 document.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed or `range` is out of bounds.
pub fn pdf_bytes_to_html(pdf_bytes: &[u8], range: &ExportPageRange) -> Result<String> {
    let (indices, layouts) = extract_pdf_layouts_range(pdf_bytes, range)?;
    let pages = extract_structured_blocks(&layouts);
    let mut html = String::from(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n\
         <title>Exported PDF</title>\n<style>\n\
         body{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;max-width:860px;margin:2rem auto;padding:0 1.25rem;line-height:1.55;color:#111827;}\n\
         section.pdf-page{padding-bottom:1.5rem;margin-bottom:2rem;border-bottom:1px solid #e5e7eb;}\n\
         table{border-collapse:collapse;width:100%;margin:1rem 0;}\n\
         th,td{border:1px solid #d1d5db;padding:0.4rem 0.6rem;text-align:left;}\n\
         thead th{background:#f3f4f6;}\n\
         </style>\n</head>\n<body>\n",
    );
    for (page_idx, blocks) in indices.iter().zip(pages.iter()) {
        let _ = writeln!(
            html,
            "<section class=\"pdf-page\" data-page=\"{}\">",
            page_idx + 1
        );
        let mut open_list: Option<bool> = None;
        let close_list = |out: &mut String, cur: &mut Option<bool>| {
            if let Some(ordered) = cur.take() {
                out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
            }
        };
        for blk in blocks {
            match blk {
                DocBlock::ListItem { ordered, text } => {
                    if open_list != Some(*ordered) {
                        close_list(&mut html, &mut open_list);
                        html.push_str(if *ordered { "<ol>\n" } else { "<ul>\n" });
                        open_list = Some(*ordered);
                    }
                    let _ = writeln!(html, "  <li>{}</li>", xml_escape(text));
                }
                other => {
                    close_list(&mut html, &mut open_list);
                    match other {
                        DocBlock::Heading { level, text } => {
                            let lvl = (*level).clamp(1, 3);
                            let _ = writeln!(html, "<h{lvl}>{}</h{lvl}>", xml_escape(text));
                        }
                        DocBlock::Paragraph(text) => {
                            let _ = writeln!(html, "<p>{}</p>", xml_escape(text));
                        }
                        DocBlock::Table(rows) => {
                            let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
                            if cols > 0 {
                                html.push_str("<table>\n<thead><tr>");
                                for c in 0..cols {
                                    let cell = rows[0].get(c).map_or("", String::as_str);
                                    let _ = write!(html, "<th>{}</th>", xml_escape(cell));
                                }
                                html.push_str("</tr></thead>\n<tbody>\n");
                                for row in rows.iter().skip(1) {
                                    html.push_str("<tr>");
                                    for c in 0..cols {
                                        let cell = row.get(c).map_or("", String::as_str);
                                        let _ = write!(html, "<td>{}</td>", xml_escape(cell));
                                    }
                                    html.push_str("</tr>\n");
                                }
                                html.push_str("</tbody>\n</table>\n");
                            }
                        }
                        DocBlock::ListItem { .. } => {}
                    }
                }
            }
        }
        close_list(&mut html, &mut open_list);
        html.push_str("</section>\n");
    }
    html.push_str("</body>\n</html>\n");
    Ok(html)
}

/// Exports `pdf_path` to a standalone HTML5 document at `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, parsing, converting, or writing fails.
pub fn pdf_to_html(pdf_path: &Path, out_path: &Path, range: &ExportPageRange) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let html = pdf_bytes_to_html(&bytes, range)?;
    write_file_atomically(out_path, html.as_bytes())
}

/// Extracts reading-order UTF-8 plain text from selected PDF pages.
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed or `range` is out of bounds.
pub fn pdf_bytes_to_plain_text(pdf_bytes: &[u8], range: &ExportPageRange) -> Result<String> {
    let doc = Document::from_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let indices = resolve_export_indices(count, range)?;
    let mut out = String::new();
    for (pos, &page_idx) in indices.iter().enumerate() {
        if pos > 0 {
            out.push_str("\n\n");
        }
        let page = doc
            .load_page(page_idx)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let text = page
            .text(None)
            .and_then(|s| s.text())
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        out.push_str(text.trim_end());
    }
    Ok(out)
}

/// Exports `pdf_path` to a UTF-8 plain text file at `out_path`.
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, parsing, extracting, or writing fails.
pub fn pdf_to_plain_text(pdf_path: &Path, out_path: &Path, range: &ExportPageRange) -> Result<()> {
    let bytes = read_file_bytes(pdf_path)?;
    let text = pdf_bytes_to_plain_text(&bytes, range)?;
    write_file_atomically(out_path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use zip::ZipArchive;

    use super::*;
    use crate::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    #[test]
    fn natural_sort_and_two_hundred_images_round_trip_to_pdf_and_png() {
        let unsorted = vec![
            PathBuf::from("photo10.png"),
            PathBuf::from("photo2.png"),
            PathBuf::from("photo1.png"),
            PathBuf::from("photo20.png"),
        ];
        let sorted = collect_sorted_image_paths(&unsorted);
        assert_eq!(
            sorted,
            vec![
                PathBuf::from("photo1.png"),
                PathBuf::from("photo2.png"),
                PathBuf::from("photo10.png"),
                PathBuf::from("photo20.png"),
            ]
        );

        let inputs: Vec<ImageInput> = (0..200)
            .map(|i| ImageInput::Rgb8 {
                width: 4,
                height: 4,
                dpi: 72.0,
                samples: vec![(i % 255) as u8; 48],
            })
            .collect();
        let pdf = images_to_pdf(&inputs, PdfPaperSize::A4, 18.0).expect("200 images to pdf");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("mupdf open");
        assert_eq!(doc.page_count().expect("count"), 200);

        let imgs = pdf_to_images(
            &pdf,
            &RasterExportOptions {
                dpi: 72.0,
                format: RasterFormat::Png,
                pages: ExportPageRange::Pages(vec![0, 199]),
            },
        )
        .expect("pdf to png");
        assert_eq!(imgs.len(), 2);
        assert_eq!(&imgs[0].bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn pdf_exports_structured_markdown_and_valid_docx() {
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "BT\n\
                /F1 20 Tf 1 0 0 1 72 720 Tm (Methods) Tj\n\
                /F1 11 Tf 1 0 0 1 72 680 Tm (Body text explaining the experiment.) Tj\n\
                1 0 0 1 72 640 Tm (ColA   ColB) Tj\n\
                1 0 0 1 72 620 Tm (10   20) Tj\n\
                ET"
            .into(),
            crop_box: None,
        });
        let pdf = b.build().expect("pdf");
        let opts = DocumentExportOptions {
            title: "Paper Export".into(),
            page_breaks: PageBreakMarkers::Include,
        };
        let md = pdf_to_markdown(&pdf, &opts).expect("md");
        assert!(md.contains("# Paper Export"), "title: {md}");
        assert!(md.contains("# Methods"), "heading: {md}");
        assert!(md.contains("| ColA | ColB |"), "table: {md}");

        let docx = pdf_to_docx(&pdf, &opts).expect("docx");
        let mut archive = ZipArchive::new(Cursor::new(docx)).expect("zip");
        let mut doc_xml = String::new();
        std::io::Read::read_to_string(
            &mut archive
                .by_name("word/document.xml")
                .expect("word/document.xml"),
            &mut doc_xml,
        )
        .expect("read xml");
        assert!(doc_xml.contains("Methods"));
        assert!(doc_xml.contains("<w:tbl>"));
    }

    #[test]
    fn export_xlsx_pptx_rtf_html_txt_and_tiff_on_zlib_corpus() {
        let pdf_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let range = ExportPageRange::Pages(vec![0, 1]);
        let tmp = std::env::temp_dir().join(format!("ecclesia-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp dir");

        let xlsx_path = tmp.join("zlib.xlsx");
        pdf_to_xlsx(&pdf_path, &xlsx_path, &range).expect("pdf_to_xlsx");
        let xlsx_bytes = std::fs::read(&xlsx_path).expect("read xlsx");
        let mut xzip = ZipArchive::new(Cursor::new(xlsx_bytes)).expect("xlsx zip");
        let mut sheet1 = String::new();
        std::io::Read::read_to_string(
            &mut xzip.by_name("xl/worksheets/sheet1.xml").expect("sheet1"),
            &mut sheet1,
        )
        .expect("read sheet1");
        assert!(sheet1.contains("<worksheet"), "valid xlsx sheet");
        assert!(xzip.by_name("xl/worksheets/sheet2.xml").is_ok());

        let pptx_path = tmp.join("zlib.pptx");
        pdf_to_pptx(&pdf_path, &pptx_path, &range, 72.0).expect("pdf_to_pptx");
        let pptx_bytes = std::fs::read(&pptx_path).expect("read pptx");
        let mut pzip = ZipArchive::new(Cursor::new(pptx_bytes)).expect("pptx zip");
        assert!(pzip.by_name("ppt/presentation.xml").is_ok());
        assert!(pzip.by_name("ppt/slides/slide1.xml").is_ok());
        assert!(pzip.by_name("ppt/slides/slide2.xml").is_ok());
        assert!(pzip.by_name("ppt/media/image1.png").is_ok());
        assert!(pzip.by_name("ppt/notesSlides/notesSlide1.xml").is_ok());

        let rtf_path = tmp.join("zlib.rtf");
        pdf_to_rtf(&pdf_path, &rtf_path, &range).expect("pdf_to_rtf");
        let rtf_str = std::fs::read_to_string(&rtf_path).expect("read rtf");
        assert!(rtf_str.starts_with("{\\rtf1"));
        assert!(rtf_str.contains("\\page"));

        let html_path = tmp.join("zlib.html");
        pdf_to_html(&pdf_path, &html_path, &range).expect("pdf_to_html");
        let html_str = std::fs::read_to_string(&html_path).expect("read html");
        assert!(html_str.contains("<!DOCTYPE html>"));
        assert!(html_str.contains("data-page=\"1\""));
        assert!(html_str.contains("data-page=\"2\""));

        let txt_path = tmp.join("zlib.txt");
        pdf_to_plain_text(&pdf_path, &txt_path, &range).expect("pdf_to_plain_text");
        let txt_str = std::fs::read_to_string(&txt_path).expect("read txt");
        assert!(txt_str.len() > 20, "extracted text: {txt_str:?}");

        let pdf_bytes = std::fs::read(&pdf_path).expect("read pdf");
        let tiffs = pdf_to_images(
            &pdf_bytes,
            &RasterExportOptions {
                dpi: 72.0,
                format: RasterFormat::Tiff,
                pages: ExportPageRange::Pages(vec![0]),
            },
        )
        .expect("pdf_to_tiff");
        assert_eq!(tiffs.len(), 1);
        assert_eq!(&tiffs[0].bytes[..4], b"II\x2a\x00");
        // Verify MuPDF itself decodes our generated TIFF cleanly.
        let tiff_doc =
            Document::from_bytes(&tiffs[0].bytes, "page.tiff").expect("mupdf opens tiff");
        assert_eq!(tiff_doc.page_count().expect("tiff pages"), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
