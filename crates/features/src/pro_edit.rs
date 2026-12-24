//! Direct on-canvas PDF text block and embedded image editing engine (Tool 5).
//!
//! Combines MuPDF 1.28.7 structured text layout and display-list image geometry with
//! `ecclesia-core::edit_content` to inspect positioned text blocks and embedded images,
//! apply reflowed text edits, and extract, replace, rotate, flip, or crop embedded images.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use ecclesia_core::edit_content::{
    ImageStreamFormat, ReplacementImage, SignatureGuard, TextBoxAlign, TextRunEdit, edit_text_run,
    extract_image, list_page_images, replace_image,
};
use ecclesia_mupdf::{Background, Document, Matrix, PageRect, Quad};

/// Error returned by direct page text and image editing operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum ProEditError {
    /// Failed to read or write a file on disk.
    Io(String),
    /// MuPDF could not open or inspect the document.
    Document(String),
    /// Underlying PDF content-editing failure.
    Edit(String),
    /// Requested page, text block, or image index was not found or out of range.
    NotFound(String),
    /// Operation arguments were invalid (for example an empty crop rectangle).
    InvalidArgument(String),
}

impl fmt::Display for ProEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "pro edit I/O error: {msg}"),
            Self::Document(msg) => write!(f, "pro edit document error: {msg}"),
            Self::Edit(msg) => write!(f, "pro edit failure: {msg}"),
            Self::NotFound(msg) => write!(f, "pro edit target not found: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "pro edit invalid argument: {msg}"),
        }
    }
}

impl std::error::Error for ProEditError {}

/// Convenience result alias for direct PDF text and image editing.
pub type Result<T> = std::result::Result<T, ProEditError>;

/// One editable text paragraph/block extracted from a PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct EditableTextBlock {
    /// Zero-based block index on the page.
    pub index: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Extracted block text in reading order.
    pub text: String,
    /// Detected or inferred font family name.
    pub font_name: String,
    /// Average font size in points.
    pub font_size_pt: f32,
    /// Bounding box of the block in top-down page points.
    pub bbox: PageRect,
    /// Line-level quads covering this block for precise content-stream removal.
    pub quads: Vec<Quad>,
    /// Number of lines in this block.
    pub line_count: usize,
}

/// One embedded image positioned on a PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct EditableImageItem {
    /// Zero-based image index on the page.
    pub index: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Indirect PDF object ID of the image XObject, when matched in page resources.
    pub object_id: Option<u32>,
    /// PDF `/Resources /XObject` key name (without leading `/`), when matched.
    pub resource_name: Option<String>,
    /// Native image width in pixels.
    pub width: u32,
    /// Native image height in pixels.
    pub height: u32,
    /// Placed bounding box on the page in top-down page points.
    pub bbox: PageRect,
    /// Color space label (e.g. `"DeviceRGB"`).
    pub color_space: String,
}

/// Complete editable inventory of text blocks and images on one PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct EditablePageModel {
    /// Zero-based page index.
    pub page: usize,
    /// Page width in points.
    pub page_width_pt: f32,
    /// Page height in points.
    pub page_height_pt: f32,
    /// Positioned editable text blocks.
    pub text_blocks: Vec<EditableTextBlock>,
    /// Positioned embedded images.
    pub images: Vec<EditableImageItem>,
}

/// Optional visual style overrides when replacing text in a block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextStyleOverride {
    /// Replacement font name (e.g. `"Helvetica"`, `"Times-Roman"`, `"Courier"`).
    pub font_name: Option<String>,
    /// Replacement font size in points.
    pub font_size_pt: Option<f32>,
    /// Replacement RGB text color in `0.0..=1.0`.
    pub color_rgb: Option<[f32; 3]>,
    /// Horizontal alignment inside the text box.
    pub align: Option<TextBoxAlign>,
    /// Optional custom reflow bounding box in top-down page points.
    pub box_rect: Option<PageRect>,
    /// When `true`, allows editing even if the document has digital signatures.
    pub allow_invalidate_signatures: bool,
}

/// Summary returned by [`apply_text_block_edit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBlockEditOutcome {
    /// Zero-based page index edited.
    pub page: usize,
    /// Wrapped lines emitted into the PDF content stream.
    pub wrapped_lines: Vec<String>,
    /// Optional font substitution or layout warning.
    pub warning: Option<String>,
}

/// Image manipulation operation supported by [`transform_embedded_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImageTransformOp {
    /// Replace the embedded image with raw 8-bit RGB samples (`width * height * 3`).
    ReplaceRgb {
        /// Replacement width in pixels.
        width: u32,
        /// Replacement height in pixels.
        height: u32,
        /// Interleaved RGB bytes.
        samples: Vec<u8>,
    },
    /// Replace the embedded image with raw 8-bit RGBA samples (`width * height * 4`).
    ReplaceRgba {
        /// Replacement width in pixels.
        width: u32,
        /// Replacement height in pixels.
        height: u32,
        /// Interleaved RGBA bytes.
        samples: Vec<u8>,
    },
    /// Replace the embedded image with encoded JPEG bytes.
    ReplaceJpeg {
        /// Replacement width in pixels.
        width: u32,
        /// Replacement height in pixels.
        height: u32,
        /// Valid JPEG/JFIF bytes.
        bytes: Vec<u8>,
    },
    /// Extract the embedded image to `output_path` without mutating the PDF.
    Extract {
        /// Destination file path (`.jpg` for JPEG streams, `.png` or `.ppm` otherwise).
        output_path: PathBuf,
    },
    /// Rotate the embedded image 90 degrees clockwise in place.
    Rotate90,
    /// Flip the embedded image horizontally (mirror left-right) in place.
    FlipH,
    /// Flip the embedded image vertically (mirror top-bottom) in place.
    FlipV,
    /// Crop the embedded image to a native pixel rectangle in place.
    Crop {
        /// Crop origin X in native pixels.
        x: u32,
        /// Crop origin Y in native pixels.
        y: u32,
        /// Crop width in native pixels.
        width: u32,
        /// Crop height in native pixels.
        height: u32,
    },
}

/// Result returned by [`transform_embedded_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageTransformOutcome {
    /// PDF XObject resource name that was inspected or updated.
    pub resource_name: String,
    /// Final image width in pixels.
    pub new_width: u32,
    /// Final image height in pixels.
    pub new_height: u32,
    /// Output path if [`ImageTransformOp::Extract`] wrote a file.
    pub extracted_path: Option<PathBuf>,
    /// Extracted payload bytes when [`ImageTransformOp::Extract`] ran.
    pub extracted_bytes: Option<Vec<u8>>,
}

/// Inspects `page` (zero-based) of `pdf_path` and extracts positioned editable text blocks
/// and embedded images using MuPDF 1.28.7 and `ecclesia-core`.
///
/// # Errors
///
/// Returns [`ProEditError`] if the file cannot be read, MuPDF cannot open the PDF, or `page`
/// is out of range.
pub fn inspect_editable_page(pdf_path: impl AsRef<Path>, page: usize) -> Result<EditablePageModel> {
    let pdf_bytes = fs::read(pdf_path.as_ref()).map_err(|e| ProEditError::Io(e.to_string()))?;
    inspect_editable_page_bytes(&pdf_bytes, page)
}

/// In-memory variant of [`inspect_editable_page`].
///
/// # Errors
///
/// Returns [`ProEditError`] if MuPDF cannot open `pdf_bytes` or `page` is out of range.
pub fn inspect_editable_page_bytes(pdf_bytes: &[u8], page: usize) -> Result<EditablePageModel> {
    let doc = Document::from_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| ProEditError::Document(e.to_string()))?;
    let page_count = doc
        .page_count()
        .map_err(|e| ProEditError::Document(e.to_string()))?;
    if page >= page_count {
        return Err(ProEditError::NotFound(format!(
            "page {page} out of range (page count {page_count})"
        )));
    }

    let default_font = doc
        .pdf_document_properties()
        .ok()
        .flatten()
        .and_then(|props| props.fonts.into_iter().next())
        .map(|f| strip_subset_prefix(&f.name))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Helvetica".to_owned());

    let loaded = doc
        .load_page(page)
        .map_err(|e| ProEditError::Document(e.to_string()))?;
    let bounds = loaded
        .bounds()
        .map_err(|e| ProEditError::Document(e.to_string()))?;
    let layout = loaded
        .text(None)
        .map_err(|e| ProEditError::Document(e.to_string()))?
        .layout();

    let mut text_blocks = Vec::with_capacity(layout.blocks.len());
    for (block_idx, block) in layout.blocks.iter().enumerate() {
        let lines = layout.lines.get(block.lines.clone()).unwrap_or(&[]);
        let mut text = String::new();
        let mut size_sum = 0.0f32;
        let mut size_count = 0usize;
        let mut quads = Vec::new();

        for (li, line) in lines.iter().enumerate() {
            if li > 0 {
                text.push('\n');
            }
            let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
            for ch in chars {
                text.push(ch.c);
                if ch.size.is_finite() && ch.size > 0.0 {
                    size_sum += ch.size;
                    size_count += 1;
                }
            }
            let r = line.bbox;
            quads.push(rect_to_quad(r));
        }

        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            continue;
        }
        let avg_size = if size_count > 0 {
            size_sum / (size_count as f32)
        } else {
            12.0
        };
        text_blocks.push(EditableTextBlock {
            index: block_idx,
            page,
            text: trimmed,
            font_name: default_font.clone(),
            font_size_pt: avg_size,
            bbox: block.bbox,
            quads,
            line_count: lines.len(),
        });
    }

    let dl_images = loaded
        .display_list(None)
        .and_then(|dl| dl.images(None))
        .unwrap_or_default();
    let xobj_images = list_page_images(pdf_bytes, page).unwrap_or_default();

    let mut images = Vec::new();
    if !xobj_images.is_empty() {
        for (idx, xobj) in xobj_images.iter().enumerate() {
            let matched_dl = dl_images
                .iter()
                .find(|d| d.width() == xobj.width && d.height() == xobj.height)
                .or_else(|| dl_images.get(idx));
            let bbox = matched_dl.map_or(
                PageRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: xobj.width as f32,
                    y1: xobj.height as f32,
                },
                |d| d.bounds(),
            );
            images.push(EditableImageItem {
                index: idx,
                page,
                object_id: Some(xobj.object_id),
                resource_name: Some(xobj.resource_name.clone()),
                width: xobj.width,
                height: xobj.height,
                bbox,
                color_space: xobj.color_space.clone(),
            });
        }
    } else {
        for (idx, d) in dl_images.iter().enumerate() {
            images.push(EditableImageItem {
                index: idx,
                page,
                object_id: None,
                resource_name: None,
                width: d.width(),
                height: d.height(),
                bbox: d.bounds(),
                color_space: "DeviceRGB".to_owned(),
            });
        }
    }

    Ok(EditablePageModel {
        page,
        page_width_pt: bounds.width(),
        page_height_pt: bounds.height(),
        text_blocks,
        images,
    })
}

/// Replaces a text block matching `old_text` on `page` with `new_text` and writes the updated PDF
/// to `out_path`.
///
/// # Errors
///
/// Returns [`ProEditError`] if the input file cannot be read, `page` is out of range, the document
/// is digitally signed and signature invalidation was not permitted, or writing `out_path` fails.
pub fn apply_text_block_edit(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    page: usize,
    old_text: &str,
    new_text: &str,
    style_override: Option<&TextStyleOverride>,
) -> Result<TextBlockEditOutcome> {
    let pdf_bytes = fs::read(pdf_path.as_ref()).map_err(|e| ProEditError::Io(e.to_string()))?;
    let model = inspect_editable_page_bytes(&pdf_bytes, page)?;

    let matched = model
        .text_blocks
        .iter()
        .find(|b| b.text == old_text)
        .or_else(|| model.text_blocks.iter().find(|b| b.text.contains(old_text)))
        .or_else(|| {
            let needle = old_text.to_ascii_lowercase();
            model
                .text_blocks
                .iter()
                .find(|b| b.text.to_ascii_lowercase().contains(&needle))
        });

    let default_style = TextStyleOverride::default();
    let style = style_override.unwrap_or(&default_style);

    let box_rect = style
        .box_rect
        .or_else(|| matched.map(|m| m.bbox))
        .unwrap_or(PageRect {
            x0: 72.0,
            y0: 72.0,
            x1: (model.page_width_pt - 72.0).max(144.0),
            y1: 180.0,
        });
    let font_name = style
        .font_name
        .clone()
        .or_else(|| matched.map(|m| m.font_name.clone()))
        .unwrap_or_else(|| "Helvetica".to_owned());
    let font_size_pt = style
        .font_size_pt
        .or_else(|| matched.map(|m| m.font_size_pt))
        .unwrap_or(12.0)
        .max(4.0);
    let target_quads = matched.map(|m| m.quads.clone()).unwrap_or_default();

    let edit = TextRunEdit {
        page,
        target_quads,
        original_text: old_text.to_owned(),
        replacement_text: new_text.to_owned(),
        font_name,
        font_size_pt,
        color_rgb: style.color_rgb.unwrap_or([0.0, 0.0, 0.0]),
        box_rect,
        align: style.align.unwrap_or(TextBoxAlign::Left),
    };
    let guard = if style.allow_invalidate_signatures {
        SignatureGuard::AllowInvalidatingSignatures
    } else {
        SignatureGuard::BlockIfSigned
    };

    let outcome =
        edit_text_run(&pdf_bytes, &edit, guard).map_err(|e| ProEditError::Edit(e.to_string()))?;
    fs::write(out_path.as_ref(), &outcome.bytes).map_err(|e| ProEditError::Io(e.to_string()))?;

    Ok(TextBlockEditOutcome {
        page,
        wrapped_lines: outcome.wrapped_lines,
        warning: outcome.warning.map(|w| w.reason),
    })
}

/// Applies an image operation (replace, extract, rotate 90 CW, flip H/V, or crop) to the
/// `image_index`-th embedded image XObject on `page`.
///
/// # Errors
///
/// Returns [`ProEditError`] if the image is not found, cannot be decoded, crop bounds are invalid,
/// or file I/O fails.
pub fn transform_embedded_image(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    page: usize,
    image_index: usize,
    op: &ImageTransformOp,
) -> Result<ImageTransformOutcome> {
    let pdf_bytes = fs::read(pdf_path.as_ref()).map_err(|e| ProEditError::Io(e.to_string()))?;
    let images =
        list_page_images(&pdf_bytes, page).map_err(|e| ProEditError::Edit(e.to_string()))?;
    let target = images.get(image_index).ok_or_else(|| {
        ProEditError::NotFound(format!(
            "image index {image_index} not found on page {page} (count {})",
            images.len()
        ))
    })?;

    match op {
        ImageTransformOp::ReplaceRgb {
            width,
            height,
            samples,
        } => {
            let updated = replace_image(
                &pdf_bytes,
                page,
                &target.resource_name,
                &ReplacementImage::Rgb8 {
                    width: *width,
                    height: *height,
                    samples: samples.clone(),
                },
            )
            .map_err(|e| ProEditError::Edit(e.to_string()))?;
            fs::write(out_path.as_ref(), updated).map_err(|e| ProEditError::Io(e.to_string()))?;
            Ok(ImageTransformOutcome {
                resource_name: target.resource_name.clone(),
                new_width: *width,
                new_height: *height,
                extracted_path: None,
                extracted_bytes: None,
            })
        }
        ImageTransformOp::ReplaceRgba {
            width,
            height,
            samples,
        } => {
            let updated = replace_image(
                &pdf_bytes,
                page,
                &target.resource_name,
                &ReplacementImage::Rgba8 {
                    width: *width,
                    height: *height,
                    samples: samples.clone(),
                },
            )
            .map_err(|e| ProEditError::Edit(e.to_string()))?;
            fs::write(out_path.as_ref(), updated).map_err(|e| ProEditError::Io(e.to_string()))?;
            Ok(ImageTransformOutcome {
                resource_name: target.resource_name.clone(),
                new_width: *width,
                new_height: *height,
                extracted_path: None,
                extracted_bytes: None,
            })
        }
        ImageTransformOp::ReplaceJpeg {
            width,
            height,
            bytes,
        } => {
            let updated = replace_image(
                &pdf_bytes,
                page,
                &target.resource_name,
                &ReplacementImage::Jpeg {
                    width: *width,
                    height: *height,
                    bytes: bytes.clone(),
                },
            )
            .map_err(|e| ProEditError::Edit(e.to_string()))?;
            fs::write(out_path.as_ref(), updated).map_err(|e| ProEditError::Io(e.to_string()))?;
            Ok(ImageTransformOutcome {
                resource_name: target.resource_name.clone(),
                new_width: *width,
                new_height: *height,
                extracted_path: None,
                extracted_bytes: None,
            })
        }
        ImageTransformOp::Extract { output_path } => {
            let extracted = extract_image(&pdf_bytes, target.object_id)
                .map_err(|e| ProEditError::Edit(e.to_string()))?;
            let payload = match extracted.format {
                ImageStreamFormat::Jpeg => extracted.bytes,
                _ => {
                    let (w, h, rgb) = decode_extracted_to_rgb8(&extracted)?;
                    encode_ppm_rgb8(w, h, &rgb)
                }
            };
            fs::write(output_path, &payload).map_err(|e| ProEditError::Io(e.to_string()))?;
            Ok(ImageTransformOutcome {
                resource_name: target.resource_name.clone(),
                new_width: extracted.width,
                new_height: extracted.height,
                extracted_path: Some(output_path.clone()),
                extracted_bytes: Some(payload),
            })
        }
        ImageTransformOp::Rotate90
        | ImageTransformOp::FlipH
        | ImageTransformOp::FlipV
        | ImageTransformOp::Crop { .. } => {
            let extracted = extract_image(&pdf_bytes, target.object_id)
                .map_err(|e| ProEditError::Edit(e.to_string()))?;
            let (w, h, rgb) = decode_extracted_to_rgb8(&extracted)?;
            let (nw, nh, out_rgb) = match op {
                ImageTransformOp::Rotate90 => rotate_rgb8_90_cw(w, h, &rgb),
                ImageTransformOp::FlipH => (w, h, flip_rgb8_horizontal(w, h, &rgb)),
                ImageTransformOp::FlipV => (w, h, flip_rgb8_vertical(w, h, &rgb)),
                ImageTransformOp::Crop {
                    x,
                    y,
                    width,
                    height,
                } => crop_rgb8(w, h, &rgb, *x, *y, *width, *height)?,
                _ => unreachable!(),
            };
            let updated = replace_image(
                &pdf_bytes,
                page,
                &target.resource_name,
                &ReplacementImage::Rgb8 {
                    width: nw,
                    height: nh,
                    samples: out_rgb,
                },
            )
            .map_err(|e| ProEditError::Edit(e.to_string()))?;
            fs::write(out_path.as_ref(), updated).map_err(|e| ProEditError::Io(e.to_string()))?;
            Ok(ImageTransformOutcome {
                resource_name: target.resource_name.clone(),
                new_width: nw,
                new_height: nh,
                extracted_path: None,
                extracted_bytes: None,
            })
        }
    }
}

fn strip_subset_prefix(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.len() > 7 && bytes[6] == b'+' && bytes[..6].iter().all(u8::is_ascii_uppercase) {
        name[7..].to_owned()
    } else {
        name.to_owned()
    }
}

fn rect_to_quad(r: PageRect) -> Quad {
    Quad {
        ul: ecclesia_mupdf::PagePoint { x: r.x0, y: r.y0 },
        ur: ecclesia_mupdf::PagePoint { x: r.x1, y: r.y0 },
        ll: ecclesia_mupdf::PagePoint { x: r.x0, y: r.y1 },
        lr: ecclesia_mupdf::PagePoint { x: r.x1, y: r.y1 },
    }
}

fn decode_extracted_to_rgb8(
    extracted: &ecclesia_core::edit_content::ExtractedImage,
) -> Result<(u32, u32, Vec<u8>)> {
    let w = extracted.width;
    let h = extracted.height;
    let pixels = (w as usize) * (h as usize);
    match extracted.format {
        ImageStreamFormat::FlateRgb => {
            if extracted.bytes.len() < pixels * 3 {
                return Err(ProEditError::Edit(
                    "decoded RGB image buffer shorter than declared dimensions".to_owned(),
                ));
            }
            Ok((w, h, extracted.bytes[..pixels * 3].to_vec()))
        }
        ImageStreamFormat::FlateGray => {
            if extracted.bytes.len() < pixels {
                return Err(ProEditError::Edit(
                    "decoded grayscale image buffer shorter than declared dimensions".to_owned(),
                ));
            }
            let mut rgb = Vec::with_capacity(pixels * 3);
            for &g in &extracted.bytes[..pixels] {
                rgb.extend_from_slice(&[g, g, g]);
            }
            Ok((w, h, rgb))
        }
        ImageStreamFormat::Jpeg | ImageStreamFormat::Other => {
            let doc = Document::from_bytes(&extracted.bytes, "image.jpg").map_err(|e| {
                ProEditError::Document(format!("could not decode image stream: {e}"))
            })?;
            let page = doc
                .load_page(0)
                .map_err(|e| ProEditError::Document(e.to_string()))?;
            let pix = page
                .render(&Matrix::IDENTITY, Background::White)
                .map_err(|e| ProEditError::Document(e.to_string()))?;
            let pw = pix.width();
            let ph = pix.height();
            let stride = pix.stride();
            let comp = pix.components();
            let samples = pix.samples();
            let mut rgb = Vec::with_capacity((pw as usize) * (ph as usize) * 3);
            for y in 0..(ph as usize) {
                let row = &samples[y * stride..];
                for x in 0..(pw as usize) {
                    let base = x * comp;
                    rgb.push(row[base]);
                    rgb.push(row[base + 1]);
                    rgb.push(row[base + 2]);
                }
            }
            Ok((pw, ph, rgb))
        }
        _ => Err(ProEditError::Edit(
            "unsupported image stream format".to_owned(),
        )),
    }
}

fn rotate_rgb8_90_cw(w: u32, h: u32, rgb: &[u8]) -> (u32, u32, Vec<u8>) {
    let wu = w as usize;
    let hu = h as usize;
    let mut out = vec![0u8; wu * hu * 3];
    for y in 0..hu {
        for x in 0..wu {
            let src = (y * wu + x) * 3;
            let nx = hu - 1 - y;
            let ny = x;
            let dst = (ny * hu + nx) * 3;
            out[dst..dst + 3].copy_from_slice(&rgb[src..src + 3]);
        }
    }
    (h, w, out)
}

fn flip_rgb8_horizontal(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let mut out = vec![0u8; wu * hu * 3];
    for y in 0..hu {
        for x in 0..wu {
            let src = (y * wu + x) * 3;
            let dst = (y * wu + (wu - 1 - x)) * 3;
            out[dst..dst + 3].copy_from_slice(&rgb[src..src + 3]);
        }
    }
    out
}

fn flip_rgb8_vertical(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let row_bytes = wu * 3;
    let mut out = vec![0u8; hu * row_bytes];
    for y in 0..hu {
        let src = y * row_bytes;
        let dst = (hu - 1 - y) * row_bytes;
        out[dst..dst + row_bytes].copy_from_slice(&rgb[src..src + row_bytes]);
    }
    out
}

fn crop_rgb8(
    w: u32,
    h: u32,
    rgb: &[u8],
    x: u32,
    y: u32,
    cw: u32,
    ch: u32,
) -> Result<(u32, u32, Vec<u8>)> {
    if cw == 0
        || ch == 0
        || x >= w
        || y >= h
        || x.saturating_add(cw) > w
        || y.saturating_add(ch) > h
    {
        return Err(ProEditError::InvalidArgument(format!(
            "crop rect ({x},{y} {cw}x{ch}) exceeds image bounds ({w}x{h})"
        )));
    }
    let wu = w as usize;
    let xu = x as usize;
    let yu = y as usize;
    let cwu = cw as usize;
    let chu = ch as usize;
    let mut out = Vec::with_capacity(cwu * chu * 3);
    for row in 0..chu {
        let start = ((yu + row) * wu + xu) * 3;
        out.extend_from_slice(&rgb[start..start + cwu * 3]);
    }
    Ok((cw, ch, out))
}

fn encode_ppm_rgb8(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    out.extend_from_slice(rgb);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_obj::build_raster_pdf;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ecclesia_pro_edit_{}_{name}", std::process::id()))
    }

    #[test]
    fn inspects_and_edits_text_block_on_pdf() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 400.0,
            height: 300.0,
            content: "BT /F1 14 Tf 40 240 Td (Original Heading) Tj ET".into(),
            crop_box: None,
        });
        let pdf = builder.build().expect("build pdf");
        let in_path = temp_path("text_in.pdf");
        let out_path = temp_path("text_out.pdf");
        fs::write(&in_path, &pdf).expect("write input");

        let model = inspect_editable_page(&in_path, 0).expect("inspect");
        assert_eq!(model.text_blocks.len(), 1);
        assert!(model.text_blocks[0].text.contains("Original Heading"));

        let outcome = apply_text_block_edit(
            &in_path,
            &out_path,
            0,
            "Original Heading",
            "Updated Title",
            Some(&TextStyleOverride {
                font_size_pt: Some(16.0),
                ..Default::default()
            }),
        )
        .expect("edit text");
        assert!(!outcome.wrapped_lines.is_empty());

        let edited = inspect_editable_page(&out_path, 0).expect("inspect edited");
        let joined: String = edited
            .text_blocks
            .iter()
            .flat_map(|b| b.text.split_whitespace())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined.contains("Updated Title"), "got: {joined}");

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&out_path);
    }

    #[test]
    fn rotates_flips_crops_and_extracts_embedded_image() {
        // 4x2 synthetic RGB image with distinct top-left red pixel.
        let mut rgb = vec![20u8; 4 * 2 * 3];
        rgb[0] = 250;
        rgb[1] = 10;
        rgb[2] = 10;
        let pdf = build_raster_pdf(&[(4, 2, 200.0, 100.0, rgb)]).expect("raster pdf");
        let in_path = temp_path("img_in.pdf");
        let rot_path = temp_path("img_rot.pdf");
        let crop_path = temp_path("img_crop.pdf");
        let ext_path = temp_path("img_ext.ppm");
        fs::write(&in_path, &pdf).expect("write");

        let model = inspect_editable_page(&in_path, 0).expect("inspect");
        assert_eq!(model.images.len(), 1);
        assert_eq!((model.images[0].width, model.images[0].height), (4, 2));

        let rot = transform_embedded_image(&in_path, &rot_path, 0, 0, &ImageTransformOp::Rotate90)
            .expect("rotate");
        assert_eq!((rot.new_width, rot.new_height), (2, 4));

        let cropped = transform_embedded_image(
            &rot_path,
            &crop_path,
            0,
            0,
            &ImageTransformOp::Crop {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
        )
        .expect("crop");
        assert_eq!((cropped.new_width, cropped.new_height), (2, 2));

        let ext = transform_embedded_image(
            &crop_path,
            &crop_path,
            0,
            0,
            &ImageTransformOp::Extract {
                output_path: ext_path.clone(),
            },
        )
        .expect("extract");
        assert!(
            ext.extracted_bytes
                .as_ref()
                .is_some_and(|b| b.starts_with(b"P6\n2 2\n255\n"))
        );

        let _ = fs::remove_file(&in_path);
        let _ = fs::remove_file(&rot_path);
        let _ = fs::remove_file(&crop_path);
        let _ = fs::remove_file(&ext_path);
    }
}
