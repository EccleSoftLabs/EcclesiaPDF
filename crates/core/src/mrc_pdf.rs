//! Three-layer Mixed Raster Content (MRC) PDF compositor.
//!
//! Builds standards-compliant PDF 1.7 documents combining:
//! - 1-bit foreground masks compressed with JBIG2 (including shared `/JBIG2Globals` batches),
//!   CCITT Group 4, or Flate,
//! - downsampled background and optional foreground color layers compressed with JPEG (`/DCTDecode`)
//!   or lossless Flate (`/FlateDecode`),
//! - full-Unicode invisible searchable text layers (`3 Tr`) backed by a compact `Type0`
//!   `/Identity-H` font and `/ToUnicode` CMap with support for rotated `Tm` matrices,
//! - nested `/Outlines` bookmarks, `/Link` annotations, and UTF-16BE `/Info` metadata.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use flate2::Compression;
use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

use crate::bilevel_codecs::{
    BilevelBitmap, CCITT_G4_GRAY_DECODE, CCITT_G4_MASK_DECODE, JBIG2_GRAY_DECODE,
    JBIG2_MASK_DECODE, Jbig2Mode, MaskCodec, encode_ccitt_g4, encode_jbig2_batch,
};
use crate::page_ops::pdf_doc::{
    PdfDocError, PdfVal, RawPdfWriter, StreamEncoding, fmt_f32, make_stream, rect_val,
};

/// PDF `/Decode` array for a 1-bit Flate-compressed `/DeviceGray` bitmap where `1` = ink and
/// `0` = white.
const FLATE_GRAY_DECODE: [f32; 2] = [1.0, 0.0];

/// PDF `/Decode` array for a 1-bit Flate-compressed `/ImageMask true` bitmap where `1` = ink
/// (painted) and `0` = background (transparent).
const FLATE_MASK_DECODE: [f32; 2] = [1.0, 0.0];

/// Default glyph advance width (in 1/1000 em) for the invisible `Type0` CIDFont.
const CID_DEFAULT_WIDTH: i64 = 600;

/// Maximum `bfchar` entries allowed per block in a PDF `/ToUnicode` CMap (ISO 32000-1 CMap specification).
const CMAP_MAX_BFCHAR_BLOCK: usize = 100;

/// Foreground color representation for a 3-layer [`MrcPageContent::Compound`] page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MrcForeground {
    /// Uniform solid RGB ink color applied through a 1-bit `/ImageMask true` stencil.
    UniformRgb([u8; 3]),
    /// Full-color RGB foreground layer composited over the background using an explicit 1-bit
    /// `/Mask` image XObject.
    ImageRgb {
        /// Width of the foreground image in pixels.
        width: u32,
        /// Height of the foreground image in pixels.
        height: u32,
        /// Interleaved 8-bit RGB pixel data (`width * height * 3` bytes).
        rgb: Vec<u8>,
    },
}

/// Visual content layers for a single MRC PDF page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MrcPageContent {
    /// Pure bilevel page (1-bit mask with a single ink color over white).
    Bilevel {
        /// 1-bit foreground mask (`1` = ink, `0` = white).
        mask: BilevelBitmap,
        /// Ink RGB color (`[0, 0, 0]` emits a single `/DeviceGray` XObject).
        ink_rgb: [u8; 3],
    },
    /// Three-layer MRC page: background RGB image, 1-bit foreground mask, and foreground color.
    Compound {
        /// 1-bit foreground mask (`1` = foreground, `0` = background).
        mask: BilevelBitmap,
        /// Background image width in pixels.
        bg_width: u32,
        /// Background image height in pixels.
        bg_height: u32,
        /// Background interleaved 8-bit RGB pixels (`bg_width * bg_height * 3` bytes).
        bg_rgb: Vec<u8>,
        /// Foreground color source (uniform RGB stencil or multi-color RGB image).
        fg: MrcForeground,
    },
    /// Single continuous-tone RGB photograph or full-color scan with no bilevel mask.
    ContinuousTone {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Interleaved 8-bit RGB pixel data (`width * height * 3` bytes).
        rgb: Vec<u8>,
    },
}

/// One invisible searchable text word placed onto an MRC PDF page (`3 Tr`).
#[derive(Debug, Clone, PartialEq)]
pub struct MrcTextWord {
    /// Unicode word text to embed in the invisible text layer.
    pub text: String,
    /// Left X in PDF points (origin at bottom-left of page).
    pub x_pt: f32,
    /// Baseline / bottom Y in PDF points (origin at bottom-left of page).
    pub y_pt: f32,
    /// Word bounding-box width in PDF points.
    pub width_pt: f32,
    /// Word bounding-box height in PDF points.
    pub height_pt: f32,
    /// Counter-clockwise rotation angle in degrees (`0.0` for horizontal text; non-zero for
    /// inverse-rotated deskewed OCR boxes).
    pub angle_deg: f32,
}

/// Destination of an [`MrcLinkAnnot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MrcLinkTarget {
    /// Internal destination pointing to a 0-based page index in the same PDF.
    Page(usize),
    /// External URI action (e.g. `https://...`).
    Uri(String),
}

/// Clickable `/Link` annotation placed on an MRC PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct MrcLinkAnnot {
    /// Rectangle `[x0, y0, x1, y1]` in PDF points (origin at bottom-left).
    pub rect_pt: [f32; 4],
    /// Link destination (internal page or external URI).
    pub target: MrcLinkTarget,
}

/// Hierarchical bookmark entry written into the PDF `/Outlines` tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrcOutlineNode {
    /// Bookmark display title (full Unicode supported via UTF-16BE).
    pub title: String,
    /// Optional 0-based target page index in the document.
    pub page_index: Option<usize>,
    /// Nested child bookmarks.
    pub children: Vec<MrcOutlineNode>,
}

/// Document `/Info` dictionary metadata for an MRC PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrcDocMetadata {
    /// Document title (`/Title`).
    pub title: Option<String>,
    /// Document author (`/Author`).
    pub author: Option<String>,
    /// Document subject (`/Subject`).
    pub subject: Option<String>,
    /// Document keywords (`/Keywords`).
    pub keywords: Option<String>,
    /// Creating application name (`/Creator`).
    pub creator: String,
}

impl Default for MrcDocMetadata {
    fn default() -> Self {
        Self {
            title: None,
            author: None,
            subject: None,
            keywords: None,
            creator: "EcclesiaPDF DjVu Converter".to_owned(),
        }
    }
}

/// Complete specification for a single page passed to [`build_mrc_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct MrcPageSpec {
    /// Page width in PDF points.
    pub width_pt: f32,
    /// Page height in PDF points.
    pub height_pt: f32,
    /// Visual raster content for this page.
    pub content: MrcPageContent,
    /// Optional invisible searchable words placed on this page.
    pub words: Vec<MrcTextWord>,
    /// Optional clickable link annotations placed on this page.
    pub links: Vec<MrcLinkAnnot>,
}

/// Compression and batching options for [`build_mrc_pdf`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MrcPdfOptions {
    /// Compression codec used for 1-bit foreground masks.
    pub mask_codec: MaskCodec,
    /// Strategy used when `mask_codec` is [`MaskCodec::Jbig2`].
    pub jbig2_mode: Jbig2Mode,
    /// JPEG quality (`1..=100`) used for color layers when `lossless_color` is `false`.
    pub jpeg_quality: u8,
    /// When `true`, encode color layers losslessly with Flate instead of JPEG.
    pub lossless_color: bool,
    /// Maximum number of consecutive mask-bearing pages grouped into one shared `/JBIG2Globals`
    /// symbol dictionary batch.
    pub shared_jbig2_batch_size: usize,
}

impl Default for MrcPdfOptions {
    fn default() -> Self {
        Self {
            mask_codec: MaskCodec::Jbig2,
            jbig2_mode: Jbig2Mode::ExactSymbolDictionary,
            jpeg_quality: 75,
            lossless_color: false,
            shared_jbig2_batch_size: 20,
        }
    }
}

/// Pre-encoded 1-bit mask payload for one page.
struct EncodedMask {
    width: u32,
    height: u32,
    codec: MaskCodec,
    bytes: Vec<u8>,
    jbig2_globals_id: Option<u32>,
}

/// Document-wide character-to-CID table for the invisible Unicode `Type0` font.
struct UnicodeCidMap {
    char_to_cid: HashMap<char, u16>,
    entries: Vec<(u16, char)>,
}

impl UnicodeCidMap {
    fn from_pages(pages: &[MrcPageSpec]) -> Self {
        let mut char_to_cid = HashMap::new();
        let mut entries = Vec::new();
        for page in pages {
            for word in &page.words {
                for ch in word.text.chars() {
                    if !char_to_cid.contains_key(&ch) && entries.len() < (u16::MAX as usize) {
                        let cid = (entries.len() + 1) as u16;
                        char_to_cid.insert(ch, cid);
                        entries.push((cid, ch));
                    }
                }
            }
        }
        Self {
            char_to_cid,
            entries,
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn encode_hex_cids(&self, text: &str) -> (String, usize) {
        let mut hex = String::with_capacity(text.len() * 4);
        let mut count = 0usize;
        for ch in text.chars() {
            if let Some(&cid) = self.char_to_cid.get(&ch) {
                let _ = write!(hex, "{cid:04X}");
                count += 1;
            }
        }
        (hex, count)
    }

    fn build_tounicode_cmap(&self) -> String {
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n\
             12 dict begin\n\
             begincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Adobe-Identity-UCS def\n\
             /CMapType 2 def\n\
             1 begincodespacerange\n\
             <0000> <FFFF>\n\
             endcodespacerange\n",
        );
        for chunk in self.entries.chunks(CMAP_MAX_BFCHAR_BLOCK) {
            let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
            for &(cid, ch) in chunk {
                let mut utf16 = [0u16; 2];
                let units = ch.encode_utf16(&mut utf16);
                let _ = write!(cmap, "<{cid:04X}> <");
                for &unit in units.iter() {
                    let _ = write!(cmap, "{unit:04X}");
                }
                cmap.push_str(">\n");
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str(
            "endcmap\n\
             CMapName currentdict /CMap defineresource pop\n\
             end\n\
             end\n",
        );
        cmap
    }
}

/// Builds a complete PDF 1.7 document from MRC page specifications, outlines, and metadata.
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidOperation`] if `pages` is empty, any page has non-positive or
/// non-finite dimensions, or an RGB image buffer does not match its declared dimensions.
/// Returns [`PdfDocError::StreamCodec`] if JBIG2, CCITT G4, JPEG, or Flate encoding fails.
pub fn build_mrc_pdf(
    pages: &[MrcPageSpec],
    outlines: &[MrcOutlineNode],
    metadata: &MrcDocMetadata,
    options: &MrcPdfOptions,
) -> Result<Vec<u8>, PdfDocError> {
    if pages.is_empty() {
        return Err(PdfDocError::InvalidOperation(
            "build_mrc_pdf requires at least one page".into(),
        ));
    }
    for (idx, page) in pages.iter().enumerate() {
        validate_page_spec(idx, page)?;
    }

    let mut writer = RawPdfWriter::new();
    let catalog_id = writer.alloc();
    let pages_id = writer.alloc();

    // Pre-allocate all page object IDs so internal /Link annotations and /Outlines can reference
    // any page cleanly on the first pass.
    let page_ids: Vec<u32> = (0..pages.len()).map(|_| writer.alloc()).collect();

    // Encode all 1-bit masks (grouping consecutive mask-bearing pages into shared JBIG2 batches).
    let encoded_masks = encode_all_masks(pages, options, &mut writer)?;

    // Build shared invisible Unicode Type0 font when any page has searchable words.
    let cid_map = UnicodeCidMap::from_pages(pages);
    let font_obj_id = if cid_map.is_empty() {
        None
    } else {
        Some(write_invisible_unicode_font(&cid_map, &mut writer)?)
    };

    // Emit each page's XObjects, content stream, link annotations, and page dictionary.
    for (page_idx, page) in pages.iter().enumerate() {
        let mut xobjects = BTreeMap::new();
        let mut content = String::new();
        let w_str = fmt_f32(page.width_pt);
        let h_str = fmt_f32(page.height_pt);

        match &page.content {
            MrcPageContent::Bilevel { ink_rgb, .. } => {
                let encoded = encoded_masks[page_idx].as_ref().ok_or_else(|| {
                    PdfDocError::StreamCodec("missing encoded mask for bilevel page".into())
                })?;
                if *ink_rgb == [0, 0, 0] {
                    let img_id = write_mask_xobject(&mut writer, encoded, false)?;
                    xobjects.insert("Im0".into(), PdfVal::Ref(img_id, 0));
                    let _ = writeln!(content, "q {w_str} 0 0 {h_str} 0 0 cm /Im0 Do Q");
                } else {
                    let mask_id = write_mask_xobject(&mut writer, encoded, true)?;
                    xobjects.insert("Im0".into(), PdfVal::Ref(mask_id, 0));
                    let [r, g, b] = rgb_u8_to_f32(*ink_rgb);
                    let _ = writeln!(
                        content,
                        "q 1 1 1 rg 0 0 {w_str} {h_str} re f {} {} {} rg {w_str} 0 0 {h_str} 0 0 cm /Im0 Do Q",
                        fmt_f32(r),
                        fmt_f32(g),
                        fmt_f32(b),
                    );
                }
            }
            MrcPageContent::Compound {
                bg_width,
                bg_height,
                bg_rgb,
                fg,
                ..
            } => {
                let encoded = encoded_masks[page_idx].as_ref().ok_or_else(|| {
                    PdfDocError::StreamCodec("missing encoded mask for compound page".into())
                })?;
                let bg_id =
                    write_color_xobject(&mut writer, *bg_width, *bg_height, bg_rgb, options, None)?;
                xobjects.insert("ImBg".into(), PdfVal::Ref(bg_id, 0));
                let _ = writeln!(content, "q {w_str} 0 0 {h_str} 0 0 cm /ImBg Do Q");

                let mask_id = write_mask_xobject(&mut writer, encoded, true)?;
                match fg {
                    MrcForeground::UniformRgb(rgb) => {
                        xobjects.insert("ImMask".into(), PdfVal::Ref(mask_id, 0));
                        let [r, g, b] = rgb_u8_to_f32(*rgb);
                        let _ = writeln!(
                            content,
                            "q {} {} {} rg {w_str} 0 0 {h_str} 0 0 cm /ImMask Do Q",
                            fmt_f32(r),
                            fmt_f32(g),
                            fmt_f32(b),
                        );
                    }
                    MrcForeground::ImageRgb { width, height, rgb } => {
                        let fg_id = write_color_xobject(
                            &mut writer,
                            *width,
                            *height,
                            rgb,
                            options,
                            Some(mask_id),
                        )?;
                        xobjects.insert("ImFg".into(), PdfVal::Ref(fg_id, 0));
                        let _ = writeln!(content, "q {w_str} 0 0 {h_str} 0 0 cm /ImFg Do Q");
                    }
                }
            }
            MrcPageContent::ContinuousTone { width, height, rgb } => {
                let img_id = write_color_xobject(&mut writer, *width, *height, rgb, options, None)?;
                xobjects.insert("Im0".into(), PdfVal::Ref(img_id, 0));
                let _ = writeln!(content, "q {w_str} 0 0 {h_str} 0 0 cm /Im0 Do Q");
            }
        }

        let has_page_text = append_invisible_text_ops(&mut content, &page.words, &cid_map);

        let content_id = writer.alloc();
        writer.set_val(
            content_id,
            &make_stream(
                BTreeMap::new(),
                content.as_bytes(),
                StreamEncoding::Flate(Compression::default()),
            )?,
        );

        let mut resources = BTreeMap::new();
        resources.insert("XObject".into(), PdfVal::Dict(xobjects));
        if has_page_text && let Some(fid) = font_obj_id {
            let mut fonts = BTreeMap::new();
            fonts.insert("F0".into(), PdfVal::Ref(fid, 0));
            resources.insert("Font".into(), PdfVal::Dict(fonts));
        }

        let annot_refs = write_link_annots(&mut writer, &page.links, &page_ids);

        let mut page_dict = BTreeMap::new();
        page_dict.insert("Type".into(), PdfVal::Name("Page".into()));
        page_dict.insert("Parent".into(), PdfVal::Ref(pages_id, 0));
        page_dict.insert(
            "MediaBox".into(),
            rect_val([0.0, 0.0, page.width_pt, page.height_pt]),
        );
        page_dict.insert("Resources".into(), PdfVal::Dict(resources));
        page_dict.insert("Contents".into(), PdfVal::Ref(content_id, 0));
        if !annot_refs.is_empty() {
            page_dict.insert("Annots".into(), PdfVal::Array(annot_refs));
        }
        writer.set_val(page_ids[page_idx], &PdfVal::Dict(page_dict));
    }

    let mut pages_dict = BTreeMap::new();
    pages_dict.insert("Type".into(), PdfVal::Name("Pages".into()));
    pages_dict.insert(
        "Kids".into(),
        PdfVal::Array(page_ids.iter().map(|&id| PdfVal::Ref(id, 0)).collect()),
    );
    pages_dict.insert("Count".into(), PdfVal::Int(page_ids.len() as i64));
    writer.set_val(pages_id, &PdfVal::Dict(pages_dict));

    let outlines_id = if outlines.is_empty() {
        None
    } else {
        let first_id = writer.alloc();
        build_outline_objects(outlines, &page_ids, first_id).map(|(root_id, objs)| {
            for (id, val) in objs {
                writer.set_val(id, &val);
            }
            root_id
        })
    };

    let mut catalog = BTreeMap::new();
    catalog.insert("Type".into(), PdfVal::Name("Catalog".into()));
    catalog.insert("Pages".into(), PdfVal::Ref(pages_id, 0));
    if let Some(oid) = outlines_id {
        catalog.insert("Outlines".into(), PdfVal::Ref(oid, 0));
    }
    writer.set_val(catalog_id, &PdfVal::Dict(catalog));

    let info_id = write_info_dict(&mut writer, metadata);

    Ok(writer.finish(catalog_id, info_id))
}

fn validate_page_spec(page_idx: usize, page: &MrcPageSpec) -> Result<(), PdfDocError> {
    if !page.width_pt.is_finite()
        || !page.height_pt.is_finite()
        || page.width_pt <= 0.0
        || page.height_pt <= 0.0
    {
        return Err(PdfDocError::InvalidOperation(format!(
            "page {page_idx} has invalid dimensions {}x{} pt",
            page.width_pt, page.height_pt
        )));
    }
    match &page.content {
        MrcPageContent::Bilevel { .. } => Ok(()),
        MrcPageContent::Compound {
            bg_width,
            bg_height,
            bg_rgb,
            fg,
            ..
        } => {
            validate_rgb_buffer(page_idx, "background", *bg_width, *bg_height, bg_rgb)?;
            if let MrcForeground::ImageRgb { width, height, rgb } = fg {
                validate_rgb_buffer(page_idx, "foreground", *width, *height, rgb)?;
            }
            Ok(())
        }
        MrcPageContent::ContinuousTone { width, height, rgb } => {
            validate_rgb_buffer(page_idx, "continuous-tone", *width, *height, rgb)
        }
    }
}

fn validate_rgb_buffer(
    page_idx: usize,
    layer: &str,
    width: u32,
    height: u32,
    rgb: &[u8],
) -> Result<(), PdfDocError> {
    if width == 0 || height == 0 {
        return Err(PdfDocError::InvalidOperation(format!(
            "page {page_idx} {layer} layer has zero dimension ({width}x{height})"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| {
            PdfDocError::InvalidOperation(format!(
                "page {page_idx} {layer} layer dimensions overflow usize"
            ))
        })?;
    if rgb.len() != expected {
        return Err(PdfDocError::InvalidOperation(format!(
            "page {page_idx} {layer} RGB buffer length mismatch: expected {expected} bytes, got {}",
            rgb.len()
        )));
    }
    Ok(())
}

fn page_mask(content: &MrcPageContent) -> Option<&BilevelBitmap> {
    match content {
        MrcPageContent::Bilevel { mask, .. } | MrcPageContent::Compound { mask, .. } => Some(mask),
        MrcPageContent::ContinuousTone { .. } => None,
    }
}

fn encode_all_masks(
    pages: &[MrcPageSpec],
    options: &MrcPdfOptions,
    writer: &mut RawPdfWriter,
) -> Result<Vec<Option<EncodedMask>>, PdfDocError> {
    let mut results: Vec<Option<EncodedMask>> = (0..pages.len()).map(|_| None).collect();
    match options.mask_codec {
        MaskCodec::Jbig2 => {
            let batch_limit = options.shared_jbig2_batch_size.max(1);
            let mut pending: Vec<(usize, &BilevelBitmap)> = Vec::new();
            for (idx, page) in pages.iter().enumerate() {
                if let Some(mask) = page_mask(&page.content) {
                    pending.push((idx, mask));
                    if pending.len() >= batch_limit {
                        flush_jbig2_batch(&pending, options.jbig2_mode, writer, &mut results)?;
                        pending.clear();
                    }
                } else if !pending.is_empty() {
                    flush_jbig2_batch(&pending, options.jbig2_mode, writer, &mut results)?;
                    pending.clear();
                }
            }
            if !pending.is_empty() {
                flush_jbig2_batch(&pending, options.jbig2_mode, writer, &mut results)?;
            }
        }
        MaskCodec::CcittG4 => {
            for (idx, page) in pages.iter().enumerate() {
                if let Some(mask) = page_mask(&page.content) {
                    let bytes = encode_ccitt_g4(mask)
                        .map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
                    results[idx] = Some(EncodedMask {
                        width: mask.width(),
                        height: mask.height(),
                        codec: MaskCodec::CcittG4,
                        bytes,
                        jbig2_globals_id: None,
                    });
                }
            }
        }
        MaskCodec::Flate => {
            for (idx, page) in pages.iter().enumerate() {
                if let Some(mask) = page_mask(&page.content) {
                    results[idx] = Some(EncodedMask {
                        width: mask.width(),
                        height: mask.height(),
                        codec: MaskCodec::Flate,
                        bytes: mask.as_bytes().to_vec(),
                        jbig2_globals_id: None,
                    });
                }
            }
        }
    }
    Ok(results)
}

fn flush_jbig2_batch(
    pending: &[(usize, &BilevelBitmap)],
    mode: Jbig2Mode,
    writer: &mut RawPdfWriter,
    results: &mut [Option<EncodedMask>],
) -> Result<(), PdfDocError> {
    let bitmaps: Vec<&BilevelBitmap> = pending.iter().map(|&(_, b)| b).collect();
    let batch =
        encode_jbig2_batch(&bitmaps, mode).map_err(|e| PdfDocError::StreamCodec(e.to_string()))?;
    let globals_id = if let Some(globals_bytes) = batch.globals {
        let gid = writer.alloc();
        writer.set_val(
            gid,
            &make_stream(BTreeMap::new(), &globals_bytes, StreamEncoding::Raw)?,
        );
        Some(gid)
    } else {
        None
    };

    for ((page_idx, bmp), page_stream) in pending.iter().zip(batch.pages) {
        results[*page_idx] = Some(EncodedMask {
            width: bmp.width(),
            height: bmp.height(),
            codec: MaskCodec::Jbig2,
            bytes: page_stream,
            jbig2_globals_id: globals_id,
        });
    }
    Ok(())
}

fn write_mask_xobject(
    writer: &mut RawPdfWriter,
    encoded: &EncodedMask,
    is_image_mask: bool,
) -> Result<u32, PdfDocError> {
    let obj_id = writer.alloc();
    let mut dict = BTreeMap::new();
    dict.insert("Type".into(), PdfVal::Name("XObject".into()));
    dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
    dict.insert("Width".into(), PdfVal::Int(i64::from(encoded.width)));
    dict.insert("Height".into(), PdfVal::Int(i64::from(encoded.height)));
    dict.insert("BitsPerComponent".into(), PdfVal::Int(1));

    if is_image_mask {
        dict.insert("ImageMask".into(), PdfVal::Bool(true));
    } else {
        dict.insert("ColorSpace".into(), PdfVal::Name("DeviceGray".into()));
    }

    let (decode, encoding) = match encoded.codec {
        MaskCodec::CcittG4 => {
            dict.insert("Filter".into(), PdfVal::Name("CCITTFaxDecode".into()));
            let mut parms = BTreeMap::new();
            parms.insert("K".into(), PdfVal::Int(-1));
            parms.insert("Columns".into(), PdfVal::Int(i64::from(encoded.width)));
            parms.insert("Rows".into(), PdfVal::Int(i64::from(encoded.height)));
            dict.insert("DecodeParms".into(), PdfVal::Dict(parms));
            let dec = if is_image_mask {
                CCITT_G4_MASK_DECODE
            } else {
                CCITT_G4_GRAY_DECODE
            };
            (dec, StreamEncoding::Raw)
        }
        MaskCodec::Jbig2 => {
            dict.insert("Filter".into(), PdfVal::Name("JBIG2Decode".into()));
            if let Some(gid) = encoded.jbig2_globals_id {
                let mut parms = BTreeMap::new();
                parms.insert("JBIG2Globals".into(), PdfVal::Ref(gid, 0));
                dict.insert("DecodeParms".into(), PdfVal::Dict(parms));
            }
            let dec = if is_image_mask {
                JBIG2_MASK_DECODE
            } else {
                JBIG2_GRAY_DECODE
            };
            (dec, StreamEncoding::Raw)
        }
        MaskCodec::Flate => {
            let dec = if is_image_mask {
                FLATE_MASK_DECODE
            } else {
                FLATE_GRAY_DECODE
            };
            (dec, StreamEncoding::Flate(Compression::default()))
        }
    };

    dict.insert(
        "Decode".into(),
        PdfVal::Array(vec![
            PdfVal::Real(f64::from(decode[0])),
            PdfVal::Real(f64::from(decode[1])),
        ]),
    );

    writer.set_val(obj_id, &make_stream(dict, &encoded.bytes, encoding)?);
    Ok(obj_id)
}

fn write_color_xobject(
    writer: &mut RawPdfWriter,
    width: u32,
    height: u32,
    rgb: &[u8],
    options: &MrcPdfOptions,
    explicit_mask_id: Option<u32>,
) -> Result<u32, PdfDocError> {
    let obj_id = writer.alloc();
    let mut dict = BTreeMap::new();
    dict.insert("Type".into(), PdfVal::Name("XObject".into()));
    dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
    dict.insert("Width".into(), PdfVal::Int(i64::from(width)));
    dict.insert("Height".into(), PdfVal::Int(i64::from(height)));
    dict.insert("ColorSpace".into(), PdfVal::Name("DeviceRGB".into()));
    dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
    if let Some(mask_id) = explicit_mask_id {
        dict.insert("Mask".into(), PdfVal::Ref(mask_id, 0));
    }

    if options.lossless_color {
        writer.set_val(
            obj_id,
            &make_stream(dict, rgb, StreamEncoding::Flate(Compression::default()))?,
        );
    } else {
        let jpeg_bytes = encode_rgb_jpeg(width, height, rgb, options.jpeg_quality)?;
        dict.insert("Filter".into(), PdfVal::Name("DCTDecode".into()));
        writer.set_val(
            obj_id,
            &make_stream(dict, &jpeg_bytes, StreamEncoding::Raw)?,
        );
    }
    Ok(obj_id)
}

fn encode_rgb_jpeg(
    width: u32,
    height: u32,
    rgb: &[u8],
    quality: u8,
) -> Result<Vec<u8>, PdfDocError> {
    let mut out = Vec::with_capacity((rgb.len() / 8).max(512));
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    encoder
        .encode(rgb, width, height, ExtendedColorType::Rgb8)
        .map_err(|e| PdfDocError::StreamCodec(format!("JPEG encode failed: {e}")))?;
    Ok(out)
}

fn rgb_u8_to_f32(rgb: [u8; 3]) -> [f32; 3] {
    [
        f32::from(rgb[0]) / 255.0,
        f32::from(rgb[1]) / 255.0,
        f32::from(rgb[2]) / 255.0,
    ]
}

fn write_invisible_unicode_font(
    cid_map: &UnicodeCidMap,
    writer: &mut RawPdfWriter,
) -> Result<u32, PdfDocError> {
    let fd_id = writer.alloc();
    let cid_font_id = writer.alloc();
    let tounicode_id = writer.alloc();
    let type0_id = writer.alloc();

    let mut fd_dict = BTreeMap::new();
    fd_dict.insert("Type".into(), PdfVal::Name("FontDescriptor".into()));
    fd_dict.insert("FontName".into(), PdfVal::Name("Helvetica".into()));
    fd_dict.insert("Flags".into(), PdfVal::Int(32));
    fd_dict.insert("FontBBox".into(), rect_val([0.0, -200.0, 1000.0, 800.0]));
    fd_dict.insert("ItalicAngle".into(), PdfVal::Int(0));
    fd_dict.insert("Ascent".into(), PdfVal::Int(800));
    fd_dict.insert("Descent".into(), PdfVal::Int(-200));
    fd_dict.insert("CapHeight".into(), PdfVal::Int(700));
    fd_dict.insert("StemV".into(), PdfVal::Int(80));
    writer.set_val(fd_id, &PdfVal::Dict(fd_dict));

    let mut cid_sys = BTreeMap::new();
    cid_sys.insert("Registry".into(), PdfVal::Str(b"Adobe".to_vec()));
    cid_sys.insert("Ordering".into(), PdfVal::Str(b"Identity".to_vec()));
    cid_sys.insert("Supplement".into(), PdfVal::Int(0));

    let mut cid_dict = BTreeMap::new();
    cid_dict.insert("Type".into(), PdfVal::Name("Font".into()));
    cid_dict.insert("Subtype".into(), PdfVal::Name("CIDFontType2".into()));
    cid_dict.insert("BaseFont".into(), PdfVal::Name("Helvetica".into()));
    cid_dict.insert("CIDSystemInfo".into(), PdfVal::Dict(cid_sys));
    cid_dict.insert("FontDescriptor".into(), PdfVal::Ref(fd_id, 0));
    cid_dict.insert("DW".into(), PdfVal::Int(CID_DEFAULT_WIDTH));
    writer.set_val(cid_font_id, &PdfVal::Dict(cid_dict));

    let cmap_str = cid_map.build_tounicode_cmap();
    writer.set_val(
        tounicode_id,
        &make_stream(
            BTreeMap::new(),
            cmap_str.as_bytes(),
            StreamEncoding::Flate(Compression::default()),
        )?,
    );

    let mut type0_dict = BTreeMap::new();
    type0_dict.insert("Type".into(), PdfVal::Name("Font".into()));
    type0_dict.insert("Subtype".into(), PdfVal::Name("Type0".into()));
    type0_dict.insert("BaseFont".into(), PdfVal::Name("Helvetica".into()));
    type0_dict.insert("Encoding".into(), PdfVal::Name("Identity-H".into()));
    type0_dict.insert(
        "DescendantFonts".into(),
        PdfVal::Array(vec![PdfVal::Ref(cid_font_id, 0)]),
    );
    type0_dict.insert("ToUnicode".into(), PdfVal::Ref(tounicode_id, 0));
    writer.set_val(type0_id, &PdfVal::Dict(type0_dict));

    Ok(type0_id)
}

fn append_invisible_text_ops(
    content: &mut String,
    words: &[MrcTextWord],
    cid_map: &UnicodeCidMap,
) -> bool {
    let mut emitted_any = false;
    let avg_advance = (CID_DEFAULT_WIDTH as f32) / 1000.0;

    for word in words {
        if word.text.is_empty()
            || !word.x_pt.is_finite()
            || !word.y_pt.is_finite()
            || !word.width_pt.is_finite()
            || !word.height_pt.is_finite()
            || !word.angle_deg.is_finite()
        {
            continue;
        }
        let (hex_cids, count) = cid_map.encode_hex_cids(&word.text);
        if count == 0 {
            continue;
        }
        if !emitted_any {
            content.push_str("q\nBT\n3 Tr\n");
            emitted_any = true;
        }
        let font_size = word.height_pt.max(1.0);
        let unscaled_w = (count as f32) * font_size * avg_advance;
        let scale_x = (word.width_pt.max(0.5) / unscaled_w).clamp(0.05, 20.0);

        if word.angle_deg.abs() > 1e-3 {
            let (sin, cos) = word.angle_deg.to_radians().sin_cos();
            let a = cos * scale_x;
            let b = sin * scale_x;
            let c = -sin;
            let d = cos;
            let _ = writeln!(
                content,
                "/F0 {} Tf {} {} {} {} {} {} Tm <{hex_cids}> Tj",
                fmt_f32(font_size),
                fmt_f32(a),
                fmt_f32(b),
                fmt_f32(c),
                fmt_f32(d),
                fmt_f32(word.x_pt),
                fmt_f32(word.y_pt),
            );
        } else {
            let _ = writeln!(
                content,
                "/F0 {} Tf {} 0 0 1 {} {} Tm <{hex_cids}> Tj",
                fmt_f32(font_size),
                fmt_f32(scale_x),
                fmt_f32(word.x_pt),
                fmt_f32(word.y_pt),
            );
        }
    }

    if emitted_any {
        content.push_str("ET\nQ\n");
    }
    emitted_any
}

fn write_link_annots(
    writer: &mut RawPdfWriter,
    links: &[MrcLinkAnnot],
    page_ids: &[u32],
) -> Vec<PdfVal> {
    let mut refs = Vec::new();
    for link in links {
        if !link.rect_pt.iter().all(|v| v.is_finite()) {
            continue;
        }
        let mut dict = BTreeMap::new();
        dict.insert("Type".into(), PdfVal::Name("Annot".into()));
        dict.insert("Subtype".into(), PdfVal::Name("Link".into()));
        dict.insert("Rect".into(), rect_val(link.rect_pt));
        dict.insert(
            "Border".into(),
            PdfVal::Array(vec![PdfVal::Int(0), PdfVal::Int(0), PdfVal::Int(0)]),
        );
        match &link.target {
            MrcLinkTarget::Page(target_idx) => {
                if let Some(&target_page_id) = page_ids.get(*target_idx) {
                    dict.insert(
                        "Dest".into(),
                        PdfVal::Array(vec![
                            PdfVal::Ref(target_page_id, 0),
                            PdfVal::Name("Fit".into()),
                        ]),
                    );
                } else {
                    continue;
                }
            }
            MrcLinkTarget::Uri(uri) => {
                if uri.is_empty() {
                    continue;
                }
                let mut action = BTreeMap::new();
                action.insert("Type".into(), PdfVal::Name("Action".into()));
                action.insert("S".into(), PdfVal::Name("URI".into()));
                action.insert("URI".into(), PdfVal::Str(uri.as_bytes().to_vec()));
                dict.insert("A".into(), PdfVal::Dict(action));
            }
        }
        let annot_id = writer.alloc();
        writer.set_val(annot_id, &PdfVal::Dict(dict));
        refs.push(PdfVal::Ref(annot_id, 0));
    }
    refs
}

/// Encodes a Rust UTF-8 string into a PDF text string, using UTF-16BE with BOM (`0xFE 0xFF`)
/// whenever non-ASCII characters are present.
pub(crate) fn pdf_text_string(text: &str) -> PdfVal {
    if text.is_ascii() {
        PdfVal::Str(text.as_bytes().to_vec())
    } else {
        let mut bytes = Vec::with_capacity(2 + text.len() * 2);
        bytes.push(0xFE);
        bytes.push(0xFF);
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        PdfVal::HexStr(bytes)
    }
}

fn write_info_dict(writer: &mut RawPdfWriter, metadata: &MrcDocMetadata) -> Option<u32> {
    let mut info = BTreeMap::new();
    if let Some(title) = metadata.title.as_deref().filter(|s| !s.is_empty()) {
        info.insert("Title".into(), pdf_text_string(title));
    }
    if let Some(author) = metadata.author.as_deref().filter(|s| !s.is_empty()) {
        info.insert("Author".into(), pdf_text_string(author));
    }
    if let Some(subject) = metadata.subject.as_deref().filter(|s| !s.is_empty()) {
        info.insert("Subject".into(), pdf_text_string(subject));
    }
    if let Some(keywords) = metadata.keywords.as_deref().filter(|s| !s.is_empty()) {
        info.insert("Keywords".into(), pdf_text_string(keywords));
    }
    if !metadata.creator.is_empty() {
        info.insert("Creator".into(), pdf_text_string(&metadata.creator));
    }
    info.insert("Producer".into(), pdf_text_string("EcclesiaPDF"));
    let info_id = writer.alloc();
    writer.set_val(info_id, &PdfVal::Dict(info));
    Some(info_id)
}

/// Counts total nodes recursively in a forest of [`MrcOutlineNode`] entries.
pub(crate) fn count_outline_nodes(nodes: &[MrcOutlineNode]) -> usize {
    nodes
        .iter()
        .map(|n| 1 + count_outline_nodes(&n.children))
        .sum()
}

/// Builds PDF `/Outlines` objects for `outlines` starting at object number `first_id`.
///
/// Returns `Some((root_outline_id, objects))` or `None` when `outlines` is empty.
pub(crate) fn build_outline_objects(
    outlines: &[MrcOutlineNode],
    page_ids: &[u32],
    first_id: u32,
) -> Option<(u32, Vec<(u32, PdfVal)>)> {
    if outlines.is_empty() {
        return None;
    }
    let mut next_id = first_id;
    let mut alloc = || {
        let id = next_id;
        next_id += 1;
        id
    };
    let root_id = alloc();
    let mut objects = Vec::new();
    let (first_child, last_child, total_count) =
        build_outline_level(outlines, root_id, page_ids, &mut alloc, &mut objects);

    let mut root_dict = BTreeMap::new();
    root_dict.insert("Type".into(), PdfVal::Name("Outlines".into()));
    root_dict.insert("First".into(), PdfVal::Ref(first_child, 0));
    root_dict.insert("Last".into(), PdfVal::Ref(last_child, 0));
    root_dict.insert("Count".into(), PdfVal::Int(total_count as i64));
    objects.push((root_id, PdfVal::Dict(root_dict)));

    Some((root_id, objects))
}

fn build_outline_level(
    nodes: &[MrcOutlineNode],
    parent_id: u32,
    page_ids: &[u32],
    alloc: &mut impl FnMut() -> u32,
    objects: &mut Vec<(u32, PdfVal)>,
) -> (u32, u32, usize) {
    let ids: Vec<u32> = (0..nodes.len()).map(|_| alloc()).collect();
    let mut total_count = 0usize;

    for (idx, node) in nodes.iter().enumerate() {
        let my_id = ids[idx];
        let mut dict = BTreeMap::new();
        dict.insert("Title".into(), pdf_text_string(&node.title));
        dict.insert("Parent".into(), PdfVal::Ref(parent_id, 0));
        if idx > 0 {
            dict.insert("Prev".into(), PdfVal::Ref(ids[idx - 1], 0));
        }
        if idx + 1 < ids.len() {
            dict.insert("Next".into(), PdfVal::Ref(ids[idx + 1], 0));
        }
        if let Some(page_idx) = node.page_index
            && let Some(&page_obj_id) = page_ids.get(page_idx)
        {
            dict.insert(
                "Dest".into(),
                PdfVal::Array(vec![
                    PdfVal::Ref(page_obj_id, 0),
                    PdfVal::Name("Fit".into()),
                ]),
            );
        }

        total_count += 1;
        if !node.children.is_empty() {
            let (first_child, last_child, child_count) =
                build_outline_level(&node.children, my_id, page_ids, alloc, objects);
            dict.insert("First".into(), PdfVal::Ref(first_child, 0));
            dict.insert("Last".into(), PdfVal::Ref(last_child, 0));
            dict.insert("Count".into(), PdfVal::Int(child_count as i64));
            total_count += child_count;
        }
        objects.push((my_id, PdfVal::Dict(dict)));
    }

    (ids[0], ids[ids.len() - 1], total_count)
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::{Background, Document, Matrix};

    use super::*;

    fn sample_rgb(pix: &ecclesia_mupdf::Pixmap, x: u32, y: u32) -> [u8; 3] {
        let off = (y as usize) * pix.stride() + (x as usize) * pix.components();
        let s = pix.samples();
        [s[off], s[off + 1], s[off + 2]]
    }

    fn assert_rgb_close(actual: [u8; 3], expected: [u8; 3], tol: i16, label: &str) {
        for ch in 0..3 {
            let diff = (i16::from(actual[ch]) - i16::from(expected[ch])).abs();
            assert!(
                diff <= tol,
                "{label}: channel {ch} mismatch: got {actual:?}, expected {expected:?} (tol {tol})"
            );
        }
    }

    fn make_filled_rgb(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width as usize) * (height as usize) * 3);
        for _ in 0..((width as usize) * (height as usize)) {
            buf.extend_from_slice(&rgb);
        }
        buf
    }

    /// Stamps a crisp 8x12 letter glyph into `bmp` at `(ox, oy)` for realistic JBIG2 / MRC tests.
    fn stamp_test_glyph(bmp: &mut BilevelBitmap, ox: u32, oy: u32, kind: usize) {
        const GLYPHS: [[&str; 12]; 4] = [
            [
                "##....##", "##....##", "##....##", "##....##", "########", "########", "##....##",
                "##....##", "##....##", "##....##", "##....##", "##....##",
            ],
            [
                ".######.", "########", "##....##", "##....##", "##....##", "##....##", "##....##",
                "##....##", "##....##", "##....##", "########", ".######.",
            ],
            [
                "########", "########", "##......", "##......", "######..", "######..", "##......",
                "##......", "##......", "##......", "########", "########",
            ],
            [
                "########", "########", "...##...", "...##...", "...##...", "...##...", "...##...",
                "...##...", "...##...", "...##...", "...##...", "...##...",
            ],
        ];
        let glyph = &GLYPHS[kind % GLYPHS.len()];
        for (dy, row) in glyph.iter().enumerate() {
            for (dx, ch) in row.bytes().enumerate() {
                if ch == b'#' {
                    bmp.set_pixel(ox + dx as u32, oy + dy as u32, true);
                }
            }
        }
    }

    #[test]
    fn mrc_pdf_renders_bilevel_compound_and_photo_pages_accurately() {
        // Mask with two solid ink rectangles: left [16..48, 16..48] and right [80..112, 16..48] on a
        // 128x64 canvas.
        let mut mask = BilevelBitmap::new_white(128, 64).expect("mask");
        for y in 16..48 {
            for x in 16..48 {
                mask.set_pixel(x, y, true);
            }
            for x in 80..112 {
                mask.set_pixel(x, y, true);
            }
        }

        let bg_color = [235u8, 220, 175];
        let bg_rgb = make_filled_rgb(32, 16, bg_color);

        // Two-color FG image: left half vivid red, right half vivid green.
        let mut fg_rgb = Vec::with_capacity(32 * 16 * 3);
        let fg_left = [215u8, 30, 35];
        let fg_right = [25u8, 185, 45];
        for _y in 0..16 {
            for x in 0..32 {
                if x < 16 {
                    fg_rgb.extend_from_slice(&fg_left);
                } else {
                    fg_rgb.extend_from_slice(&fg_right);
                }
            }
        }

        let uniform_ink = [30u8, 55, 195];
        let colored_bilevel_ink = [180u8, 25, 45];
        let photo_color = [60u8, 140, 210];
        let photo_rgb = make_filled_rgb(64, 32, photo_color);

        let pages = vec![
            // Page 0: Bilevel black ink
            MrcPageSpec {
                width_pt: 128.0,
                height_pt: 64.0,
                content: MrcPageContent::Bilevel {
                    mask: mask.clone(),
                    ink_rgb: [0, 0, 0],
                },
                words: Vec::new(),
                links: Vec::new(),
            },
            // Page 1: Bilevel colored ink (exercises /ImageMask stencil over white)
            MrcPageSpec {
                width_pt: 128.0,
                height_pt: 64.0,
                content: MrcPageContent::Bilevel {
                    mask: mask.clone(),
                    ink_rgb: colored_bilevel_ink,
                },
                words: Vec::new(),
                links: Vec::new(),
            },
            // Page 2: Compound with UniformRgb foreground
            MrcPageSpec {
                width_pt: 128.0,
                height_pt: 64.0,
                content: MrcPageContent::Compound {
                    mask: mask.clone(),
                    bg_width: 32,
                    bg_height: 16,
                    bg_rgb: bg_rgb.clone(),
                    fg: MrcForeground::UniformRgb(uniform_ink),
                },
                words: Vec::new(),
                links: Vec::new(),
            },
            // Page 3: Compound with multi-color ImageRgb foreground (explicit /Mask)
            MrcPageSpec {
                width_pt: 128.0,
                height_pt: 64.0,
                content: MrcPageContent::Compound {
                    mask: mask.clone(),
                    bg_width: 32,
                    bg_height: 16,
                    bg_rgb: bg_rgb.clone(),
                    fg: MrcForeground::ImageRgb {
                        width: 32,
                        height: 16,
                        rgb: fg_rgb.clone(),
                    },
                },
                words: Vec::new(),
                links: Vec::new(),
            },
            // Page 4: ContinuousTone photo
            MrcPageSpec {
                width_pt: 128.0,
                height_pt: 64.0,
                content: MrcPageContent::ContinuousTone {
                    width: 64,
                    height: 32,
                    rgb: photo_rgb.clone(),
                },
                words: Vec::new(),
                links: Vec::new(),
            },
        ];

        for &(codec, lossless) in &[
            (MaskCodec::Jbig2, false),
            (MaskCodec::CcittG4, false),
            (MaskCodec::Flate, true),
        ] {
            let opts = MrcPdfOptions {
                mask_codec: codec,
                jbig2_mode: Jbig2Mode::ExactSymbolDictionary,
                jpeg_quality: 85,
                lossless_color: lossless,
                shared_jbig2_batch_size: 2,
            };
            let pdf = build_mrc_pdf(&pages, &[], &MrcDocMetadata::default(), &opts)
                .expect("build MRC PDF");
            let doc = Document::from_bytes(&pdf, "application/pdf").expect("open MRC PDF");
            assert_eq!(doc.page_count().expect("page count"), 5);

            let tol = if lossless { 2 } else { 15 };

            // Page 0: Bilevel black ink
            let p0 = doc
                .load_page(0)
                .expect("p0")
                .render(&Matrix::IDENTITY, Background::White)
                .expect("render p0");
            assert_rgb_close(
                sample_rgb(&p0, 32, 32),
                [0, 0, 0],
                2,
                &format!("{codec:?} p0 ink"),
            );
            assert_rgb_close(
                sample_rgb(&p0, 64, 32),
                [255, 255, 255],
                2,
                &format!("{codec:?} p0 white"),
            );

            // Page 1: Bilevel colored ink
            let p1 = doc
                .load_page(1)
                .expect("p1")
                .render(&Matrix::IDENTITY, Background::White)
                .expect("render p1");
            assert_rgb_close(
                sample_rgb(&p1, 32, 32),
                colored_bilevel_ink,
                3,
                &format!("{codec:?} p1 colored ink"),
            );
            assert_rgb_close(
                sample_rgb(&p1, 64, 32),
                [255, 255, 255],
                2,
                &format!("{codec:?} p1 white"),
            );

            // Page 2: Compound UniformRgb
            let p2 = doc
                .load_page(2)
                .expect("p2")
                .render(&Matrix::IDENTITY, Background::White)
                .expect("render p2");
            assert_rgb_close(
                sample_rgb(&p2, 32, 32),
                uniform_ink,
                3,
                &format!("{codec:?} p2 uniform FG"),
            );
            assert_rgb_close(
                sample_rgb(&p2, 64, 32),
                bg_color,
                tol,
                &format!("{codec:?} p2 BG"),
            );

            // Page 3: Compound multi-color ImageRgb with explicit /Mask
            let p3 = doc
                .load_page(3)
                .expect("p3")
                .render(&Matrix::IDENTITY, Background::White)
                .expect("render p3");
            assert_rgb_close(
                sample_rgb(&p3, 32, 32),
                fg_left,
                tol,
                &format!("{codec:?} p3 left red FG"),
            );
            assert_rgb_close(
                sample_rgb(&p3, 96, 32),
                fg_right,
                tol,
                &format!("{codec:?} p3 right green FG"),
            );
            assert_rgb_close(
                sample_rgb(&p3, 64, 32),
                bg_color,
                tol,
                &format!("{codec:?} p3 BG show-through"),
            );

            // Page 4: ContinuousTone
            let p4 = doc
                .load_page(4)
                .expect("p4")
                .render(&Matrix::IDENTITY, Background::White)
                .expect("render p4");
            assert_rgb_close(
                sample_rgb(&p4, 64, 32),
                photo_color,
                tol,
                &format!("{codec:?} p4 photo"),
            );
        }

        // Size comparison: realistic 300-DPI-equivalent Compound MRC page vs flat 300-DPI JPEG of
        // the exact same page content.
        let full_w = 1200u32;
        let full_h = 1600u32;
        let mut dense_mask = BilevelBitmap::new_white(full_w, full_h).expect("dense mask");
        for row in 0..60u32 {
            let oy = 40 + row * 24;
            for col in 0..90u32 {
                let ox = 40 + col * 12;
                stamp_test_glyph(
                    &mut dense_mask,
                    ox,
                    oy,
                    (row as usize * 7 + col as usize) % 4,
                );
            }
        }
        // Smooth paper gradient background at 1/3 resolution (100 DPI).
        let bg_w = full_w / 3;
        let bg_h = full_h / 3;
        let mut grad_bg = Vec::with_capacity((bg_w as usize) * (bg_h as usize) * 3);
        for y in 0..bg_h {
            for x in 0..bg_w {
                let r = (240 - ((x * 20) / bg_w)) as u8;
                let g = (232 - ((y * 20) / bg_h)) as u8;
                let b = 205u8;
                grad_bg.extend_from_slice(&[r, g, b]);
            }
        }
        let mrc_page = MrcPageSpec {
            width_pt: 288.0,
            height_pt: 384.0,
            content: MrcPageContent::Compound {
                mask: dense_mask,
                bg_width: bg_w,
                bg_height: bg_h,
                bg_rgb: grad_bg,
                fg: MrcForeground::UniformRgb([15, 15, 20]),
            },
            words: Vec::new(),
            links: Vec::new(),
        };
        let mrc_opts = MrcPdfOptions {
            mask_codec: MaskCodec::Jbig2,
            jbig2_mode: Jbig2Mode::ExactSymbolDictionary,
            jpeg_quality: 75,
            lossless_color: false,
            shared_jbig2_batch_size: 20,
        };
        let mrc_pdf =
            build_mrc_pdf(&[mrc_page], &[], &MrcDocMetadata::default(), &mrc_opts).expect("mrc");

        // Render the MRC page at full 300 DPI (scale = 300/72) and compress as a flat JPEG PDF.
        let mrc_doc = Document::from_bytes(&mrc_pdf, "application/pdf").expect("open mrc");
        let rendered = mrc_doc
            .load_page(0)
            .expect("mrc p0")
            .render(
                &Matrix::scale(300.0 / 72.0, 300.0 / 72.0),
                Background::White,
            )
            .expect("render 300dpi");
        let rw = rendered.width();
        let rh = rendered.height();
        let mut flat_rgb = Vec::with_capacity((rw as usize) * (rh as usize) * 3);
        for y in 0..rh {
            for x in 0..rw {
                flat_rgb.extend_from_slice(&sample_rgb(&rendered, x, y));
            }
        }
        let flat_page = MrcPageSpec {
            width_pt: 288.0,
            height_pt: 384.0,
            content: MrcPageContent::ContinuousTone {
                width: rw,
                height: rh,
                rgb: flat_rgb,
            },
            words: Vec::new(),
            links: Vec::new(),
        };
        let flat_jpeg_pdf = build_mrc_pdf(&[flat_page], &[], &MrcDocMetadata::default(), &mrc_opts)
            .expect("flat jpeg");

        eprintln!(
            "300-DPI 1200x1600 Compound MRC vs Flat JPEG PDF: MRC={} B, FlatJPEG={} B ({:.1}x smaller)",
            mrc_pdf.len(),
            flat_jpeg_pdf.len(),
            (flat_jpeg_pdf.len() as f64) / (mrc_pdf.len() as f64),
        );
        assert!(
            mrc_pdf.len() < flat_jpeg_pdf.len(),
            "expected Compound MRC PDF ({} B) to be smaller than 300-DPI flat JPEG PDF ({} B)",
            mrc_pdf.len(),
            flat_jpeg_pdf.len()
        );
    }

    #[test]
    fn mrc_pdf_embeds_unicode_text_rotated_tm_outlines_and_links() {
        let blank_mask = BilevelBitmap::new_white(64, 64).expect("blank mask");
        let pages = vec![
            MrcPageSpec {
                width_pt: 612.0,
                height_pt: 792.0,
                content: MrcPageContent::Bilevel {
                    mask: blank_mask.clone(),
                    ink_rgb: [0, 0, 0],
                },
                words: vec![
                    MrcTextWord {
                        text: "Café".to_owned(),
                        x_pt: 72.0,
                        y_pt: 700.0,
                        width_pt: 40.0,
                        height_pt: 14.0,
                        angle_deg: 0.0,
                    },
                    MrcTextWord {
                        text: "α+β=γ".to_owned(),
                        x_pt: 124.0,
                        y_pt: 700.0,
                        width_pt: 55.0,
                        height_pt: 14.0,
                        angle_deg: 0.0,
                    },
                    MrcTextWord {
                        text: "Привет".to_owned(),
                        x_pt: 72.0,
                        y_pt: 660.0,
                        width_pt: 60.0,
                        height_pt: 14.0,
                        angle_deg: 0.0,
                    },
                    MrcTextWord {
                        text: "Deskewed".to_owned(),
                        x_pt: 72.0,
                        y_pt: 600.0,
                        width_pt: 80.0,
                        height_pt: 14.0,
                        angle_deg: 2.5,
                    },
                ],
                links: vec![
                    MrcLinkAnnot {
                        rect_pt: [72.0, 500.0, 200.0, 520.0],
                        target: MrcLinkTarget::Page(1),
                    },
                    MrcLinkAnnot {
                        rect_pt: [72.0, 460.0, 260.0, 480.0],
                        target: MrcLinkTarget::Uri("https://example.org/djvu".to_owned()),
                    },
                ],
            },
            MrcPageSpec {
                width_pt: 612.0,
                height_pt: 792.0,
                content: MrcPageContent::Bilevel {
                    mask: blank_mask,
                    ink_rgb: [0, 0, 0],
                },
                words: vec![MrcTextWord {
                    text: "ChapterTwo".to_owned(),
                    x_pt: 72.0,
                    y_pt: 700.0,
                    width_pt: 90.0,
                    height_pt: 16.0,
                    angle_deg: 0.0,
                }],
                links: Vec::new(),
            },
        ];

        let outlines = vec![MrcOutlineNode {
            title: "Chapitre 1: Café".to_owned(),
            page_index: Some(0),
            children: vec![MrcOutlineNode {
                title: "Section 1.1 α".to_owned(),
                page_index: Some(1),
                children: Vec::new(),
            }],
        }];

        let metadata = MrcDocMetadata {
            title: Some("DjVu Monograph: Café".to_owned()),
            author: Some("Évariste Galois".to_owned()),
            subject: Some("MRC PDF Verification".to_owned()),
            keywords: Some("djvu, mrc, jbig2".to_owned()),
            ..MrcDocMetadata::default()
        };

        let pdf = build_mrc_pdf(&pages, &outlines, &metadata, &MrcPdfOptions::default())
            .expect("build unicode MRC PDF");

        // Verify raw decoded page 0 content stream contains a rotated `Tm` matrix for angle_deg=2.5.
        let parsed = crate::page_ops::pdf_doc::ParsedPdf::parse(&pdf).expect("parse pdf");
        let page_objs = parsed.page_objects().expect("page objects");
        let streams = parsed
            .page_decoded_content_streams(page_objs[0])
            .expect("streams");
        let content_str = String::from_utf8_lossy(&streams[0]);
        assert!(
            content_str.contains("-0.0436 0.999") && content_str.contains("Tm"),
            "expected rotated Tm coefficients for 2.5 deg in content stream: {content_str}"
        );

        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open unicode MRC PDF");
        assert_eq!(doc.page_count().expect("count"), 2);

        let p0 = doc.load_page(0).expect("load p0");
        let extracted = p0.text(None).expect("stext").text().expect("text");
        assert!(
            extracted.contains("Café"),
            "expected 'Café' in extracted text: {extracted:?}"
        );
        assert!(
            extracted.contains("α+β=γ"),
            "expected 'α+β=γ' in extracted text: {extracted:?}"
        );
        assert!(
            extracted.contains("Привет"),
            "expected 'Привет' in extracted text: {extracted:?}"
        );
        assert!(
            extracted.contains("Deskewed"),
            "expected rotated 'Deskewed' in extracted text: {extracted:?}"
        );

        let links = p0.links().expect("links");
        assert_eq!(links.len(), 2, "expected 2 link annotations, got {links:?}");
        assert!(
            links.iter().any(|l| l.target.is_some_and(|t| t.page == 1)),
            "expected internal GoTo link to page 1, got {links:?}"
        );
        assert!(
            links.iter().any(|l| l.uri == "https://example.org/djvu"),
            "expected external URI link, got {links:?}"
        );

        let doc_outlines = doc.outline().expect("outline");
        assert_eq!(doc_outlines.len(), 1);
        assert_eq!(doc_outlines[0].title, "Chapitre 1: Café");
        assert_eq!(doc_outlines[0].page, Some(0));
        assert_eq!(doc_outlines[0].children.len(), 1);
        assert_eq!(doc_outlines[0].children[0].title, "Section 1.1 α");
        assert_eq!(doc_outlines[0].children[0].page, Some(1));

        let props = doc
            .pdf_document_properties()
            .expect("props")
            .expect("is pdf");
        assert!(
            props
                .info
                .iter()
                .any(|(k, v)| k == "Title" && v == "DjVu Monograph: Café"),
            "expected Unicode Title in /Info, got {:?}",
            props.info
        );
        assert!(
            props
                .info
                .iter()
                .any(|(k, v)| k == "Author" && v == "Évariste Galois"),
            "expected Unicode Author in /Info, got {:?}",
            props.info
        );
    }
}
