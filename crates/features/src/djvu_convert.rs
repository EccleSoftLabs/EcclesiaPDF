//! DjVu document and ebook converter supporting MRC PDF, EPUB 3, CBZ, TIFF, images, text, and Markdown.
//!
//! Converts single-page `FORM:DJVU`, bundled multi-page `FORM:DJVM`, and indirect multi-file
//! `FORM:DJVM` books into:
//! - Mixed Raster Content (MRC) searchable PDFs via [`ecclesia_core::mrc_pdf::build_mrc_pdf`],
//! - Fixed-layout (pre-paginated) and reflowable EPUB 3 packages,
//! - CBZ comic archives with `ComicInfo.xml` metadata,
//! - Multi-page lossless CCITT G4 / Deflate TIFF archives,
//! - Per-page PNG, JPEG, and lossless WebP image directories,
//! - Plain UTF-8 text and structured Markdown with bookmarks.
//!
//! Optional OCR (`MissingTextOnly` or `ForceAll`) runs on a separate deskewed temporary buffer
//! without modifying the native MRC layers, mapping recognized word boxes back onto the un-rotated
//! page via [`inverse_rotate_ocr_box`].

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use djvu_rs::annotation::Shape;
use djvu_rs::djvu_document::{DjVuBookmark, DjVuDocument, DjVuPage, DocError};
use djvu_rs::djvu_render::{self, DecodedForeground, DecodedMrcLayers, RenderOptions};
use djvu_rs::text::{Rect as DjvuTextRect, TextLayer, TextZone, TextZoneKind};
use ecclesia_core::bilevel_codecs::{
    BilevelBitmap, Jbig2Mode, MaskCodec, TiffPageData, TiffPageInput, write_multipage_tiff,
};
use ecclesia_core::mrc_pdf::{
    MrcDocMetadata, MrcForeground, MrcLinkAnnot, MrcLinkTarget, MrcOutlineNode, MrcPageContent,
    MrcPageSpec, MrcPdfOptions, MrcTextWord, build_mrc_pdf,
};
use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::ocr::{
    AutoOcrEngine, BinarizeMode, DenoiseMode, DeskewMode, DeterministicTestEngine, OcrConfig,
    OcrEngine, PageImageInput, PixelFormat, PreprocessConfig, TesseractCliEngine, WindowsOcrEngine,
    discover_tesseract, preprocess_image, resolve_tesseract_in_path,
};

/// Minimum allowed fixed DPI target.
const MIN_FIXED_DPI: u32 = 72;

/// Maximum allowed fixed DPI target.
const MAX_FIXED_DPI: u32 = 600;

/// Minimum allowed explicit JPEG quality override.
const MIN_JPEG_QUALITY: u8 = 40;

/// Maximum allowed explicit JPEG quality override.
const MAX_JPEG_QUALITY: u8 = 98;

/// Upper DPI bound for images sent to OCR engines to keep recognition responsive.
const MAX_OCR_DPI: u32 = 300;

/// Fallback DPI when a DjVu `INFO` chunk reports `0`.
const DEFAULT_DJVU_DPI: u32 = 300;

/// Minimum skew magnitude (degrees) at which [`preprocess_image`] actually rotates pixels.
const PREPROCESS_DESKEW_THRESHOLD_DEG: f32 = 0.25;

/// Monotonic sequence counter for unique temporary sibling files during atomic writes.
static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Public Error, Enum, and Option Types
// ============================================================================

/// Error returned by DjVu discovery and conversion operations.
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum DjvuConvertError {
    /// Filesystem I/O failure while reading inputs or writing outputs.
    Io(std::io::Error),
    /// DjVu container parsing or layer decoding failed.
    Decode(String),
    /// MRC PDF assembly failed.
    Pdf(String),
    /// Image, TIFF, EPUB, or CBZ encoding failed.
    Encode(String),
    /// OCR preprocessing or recognition failed.
    Ocr(String),
    /// Caller supplied an invalid conversion option or page selection.
    InvalidOption(String),
    /// Input, output, or indirect DjVu component path violated confinement rules.
    PathTraversal(String),
    /// Conversion was cancelled via the caller's cancellation flag.
    Cancelled,
}

impl fmt::Display for DjvuConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "i/o error during djvu conversion: {err}"),
            Self::Decode(msg) => write!(f, "djvu decode error: {msg}"),
            Self::Pdf(msg) => write!(f, "pdf build error: {msg}"),
            Self::Encode(msg) => write!(f, "output encoding error: {msg}"),
            Self::Ocr(msg) => write!(f, "ocr error: {msg}"),
            Self::InvalidOption(msg) => write!(f, "invalid conversion option: {msg}"),
            Self::PathTraversal(msg) => write!(f, "path traversal rejected: {msg}"),
            Self::Cancelled => f.write_str("djvu conversion cancelled"),
        }
    }
}

impl std::error::Error for DjvuConvertError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Decode(_)
            | Self::Pdf(_)
            | Self::Encode(_)
            | Self::Ocr(_)
            | Self::InvalidOption(_)
            | Self::PathTraversal(_)
            | Self::Cancelled => None,
        }
    }
}

impl From<std::io::Error> for DjvuConvertError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Target output format for DjVu conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DjvuOutputFormat {
    /// Searchable MRC PDF document (`.pdf`).
    #[default]
    Pdf,
    /// EPUB 3 ebook archive (`.epub`), fixed-layout or reflowable.
    Epub,
    /// Comic Book ZIP archive (`.cbz`).
    Cbz,
    /// Multi-page TIFF archive (`.tiff`).
    Tiff,
    /// Directory of per-page lossless PNG images (`.png`).
    Png,
    /// Directory of per-page JPEG images (`.jpg`).
    Jpeg,
    /// Directory of per-page lossless WebP images (`.webp`).
    Webp,
    /// Plain UTF-8 text document (`.txt`).
    Text,
    /// Structured Markdown document (`.md`).
    Markdown,
}

impl DjvuOutputFormat {
    /// Ordered list of every supported output format.
    pub const ALL: [Self; 9] = [
        Self::Pdf,
        Self::Epub,
        Self::Cbz,
        Self::Tiff,
        Self::Png,
        Self::Jpeg,
        Self::Webp,
        Self::Text,
        Self::Markdown,
    ];

    /// Canonical lowercase file extension (without a leading dot).
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Epub => "epub",
            Self::Cbz => "cbz",
            Self::Tiff => "tiff",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Text => "txt",
            Self::Markdown => "md",
        }
    }

    /// Short human-readable label for UI pickers and reports.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Epub => "EPUB",
            Self::Cbz => "CBZ",
            Self::Tiff => "TIFF",
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Text => "Text",
            Self::Markdown => "Markdown",
        }
    }

    /// Returns `true` when this format writes one image file per page into an output directory.
    #[must_use]
    pub const fn is_directory_output(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Webp)
    }

    /// Parses a format from a file extension (with or without a leading `.`, case-insensitive).
    #[must_use]
    pub fn from_extension(ext: &str) -> Option<Self> {
        let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        match normalized.as_str() {
            "pdf" => Some(Self::Pdf),
            "epub" => Some(Self::Epub),
            "cbz" => Some(Self::Cbz),
            "tiff" | "tif" => Some(Self::Tiff),
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            "txt" | "text" => Some(Self::Text),
            "md" | "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }
}

impl FromStr for DjvuOutputFormat {
    type Err = DjvuConvertError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_extension(s).ok_or_else(|| {
            DjvuConvertError::InvalidOption(format!("unsupported output format '{s}'"))
        })
    }
}

/// EPUB 3 pagination layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EpubLayout {
    /// Pre-paginated fixed-layout EPUB 3 with per-page images and transparent text overlays.
    #[default]
    Fixed,
    /// Reflowable EPUB 3 chapters built from extracted or OCR text (falling back to images).
    Reflowable,
}

impl FromStr for EpubLayout {
    type Err = DjvuConvertError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fixed" => Ok(Self::Fixed),
            "reflowable" => Ok(Self::Reflowable),
            _ => Err(DjvuConvertError::InvalidOption(format!(
                "unsupported epub layout '{s}' (expected 'fixed' or 'reflowable')"
            ))),
        }
    }
}

/// Quality and compression preset for MRC PDF and raster output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DjvuPdfPreset {
    /// Aggressive compression: JBIG2 symbol dictionary, JPEG q=55, 100 DPI background, 300 DPI mask.
    UltraSmall,
    /// Balanced quality and size: JBIG2 symbol dictionary, JPEG q=75, 150 DPI background, 400 DPI mask.
    #[default]
    Balanced,
    /// Crisp archival quality: lossless JBIG2 generic, JPEG q=90, native background, 600 DPI mask.
    HighClarity,
    /// Lossless archival preservation: CCITT G4 masks, Flate color layers, native DPI throughout.
    Lossless,
}

impl FromStr for DjvuPdfPreset {
    type Err = DjvuConvertError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ultra-small" | "ultrasmall" => Ok(Self::UltraSmall),
            "balanced" => Ok(Self::Balanced),
            "high-clarity" | "highclarity" => Ok(Self::HighClarity),
            "lossless" => Ok(Self::Lossless),
            _ => Err(DjvuConvertError::InvalidOption(format!(
                "unsupported pdf preset '{s}'"
            ))),
        }
    }
}

/// Target resolution policy for rendered or downsampled pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DpiTarget {
    /// Preserve the page's native DjVu `INFO` resolution (subject to preset caps where applicable).
    #[default]
    Native,
    /// Target a fixed resolution in DPI (validated in `72..=600`).
    Fixed(u32),
}

/// OCR execution policy during DjVu conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DjvuOcrMode {
    /// Never run OCR; use only embedded DjVu text if present.
    #[default]
    Off,
    /// Run OCR only on pages that have no non-whitespace embedded DjVu text.
    MissingTextOnly,
    /// Run OCR on every selected page, replacing any embedded DjVu text.
    ForceAll,
}

impl FromStr for DjvuOcrMode {
    type Err = DjvuConvertError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "missing" | "missing-text" | "missing_text" => Ok(Self::MissingTextOnly),
            "force" | "all" | "force-all" => Ok(Self::ForceAll),
            _ => Err(DjvuConvertError::InvalidOption(format!(
                "unsupported ocr mode '{s}'"
            ))),
        }
    }
}

/// OCR engine backend selector for DjVu conversion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DjvuOcrBackend {
    /// Automatically prefer Tesseract CLI when available, falling back to Windows OCR.
    #[default]
    Auto,
    /// Explicitly invoke the Tesseract CLI backend.
    Tesseract,
    /// Explicitly invoke the Windows built-in `Windows.Media.Ocr` backend.
    Windows,
    /// Deterministic in-memory test backend returning the supplied text on every OCR'd page.
    Test(String),
}

/// Full configuration for [`convert_djvu_file`] and [`convert_djvu_batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjvuConvertOptions {
    /// Target output format.
    pub format: DjvuOutputFormat,
    /// EPUB layout mode (used when `format == DjvuOutputFormat::Epub`).
    pub epub_layout: EpubLayout,
    /// Quality and compression preset for MRC PDF and lossy image formats.
    pub preset: DjvuPdfPreset,
    /// Explicit 1-bit mask codec override for MRC PDF output.
    pub mask_codec: Option<MaskCodec>,
    /// Target resolution policy.
    pub dpi: DpiTarget,
    /// Explicit JPEG quality override (`40..=98`) for lossy color encoding.
    pub jpeg_quality: Option<u8>,
    /// Optional 0-based page indices to convert (`None` converts all pages in order).
    pub pages: Option<Vec<usize>>,
    /// Preserve DjVu `NAVM` outline bookmarks in PDF, EPUB, and Markdown output.
    pub preserve_bookmarks: bool,
    /// Preserve DjVu `ANTz`/`ANTa` hyperlinks in PDF and Fixed-layout EPUB output.
    pub preserve_links: bool,
    /// Preserve embedded DjVu `TXTz`/`TXTa` text layers when OCR does not replace them.
    pub preserve_text: bool,
    /// OCR execution policy.
    pub ocr_mode: DjvuOcrMode,
    /// Ordered OCR language codes (e.g. `["eng"]`).
    pub ocr_languages: Vec<String>,
    /// OCR engine backend selection.
    pub ocr_backend: DjvuOcrBackend,
    /// Optional custom path to a Tesseract binary or installation directory.
    pub ocr_tesseract_path: Option<PathBuf>,
    /// Optional worker thread count (clamped to `1..=16`).
    pub threads: Option<usize>,
    /// Optional filesystem confinement root; rejects inputs, outputs, and indirect components outside it.
    pub allowed_root: Option<PathBuf>,
}

impl Default for DjvuConvertOptions {
    fn default() -> Self {
        Self {
            format: DjvuOutputFormat::Pdf,
            epub_layout: EpubLayout::Fixed,
            preset: DjvuPdfPreset::Balanced,
            mask_codec: None,
            dpi: DpiTarget::Native,
            jpeg_quality: None,
            pages: None,
            preserve_bookmarks: true,
            preserve_links: true,
            preserve_text: true,
            ocr_mode: DjvuOcrMode::Off,
            ocr_languages: vec!["eng".to_owned()],
            ocr_backend: DjvuOcrBackend::Auto,
            ocr_tesseract_path: None,
            threads: None,
            allowed_root: None,
        }
    }
}

/// Incremental progress update reported during single-file or batch conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjvuConvertProgress {
    /// Number of pages completed so far (`0..=total_pages`).
    pub current_page: usize,
    /// Total number of pages scheduled for conversion.
    pub total_pages: usize,
    /// Human-readable description of the active conversion stage.
    pub stage: String,
    /// Output bytes written so far (`0` until serialization completes).
    pub bytes_written: u64,
}

/// Summary metrics returned by [`convert_djvu_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjvuConvertReport {
    /// Source DjVu file path.
    pub input: PathBuf,
    /// Destination file or directory path.
    pub output: PathBuf,
    /// Output format produced.
    pub format: DjvuOutputFormat,
    /// Total number of pages in the source DjVu document.
    pub total_pages: usize,
    /// Number of pages converted into the output.
    pub converted_pages: usize,
    /// Number of pages on which OCR was executed.
    pub pages_ocred: usize,
    /// Number of pages encoded using structured MRC layers (bilevel or 3-layer compound).
    pub mrc_pages: usize,
    /// Size of the source DjVu file (including referenced indirect components), in bytes.
    pub input_bytes: u64,
    /// Total size of the written output file or image directory contents, in bytes.
    pub output_bytes: u64,
    /// Wall-clock conversion duration in milliseconds.
    pub elapsed_ms: u64,
}

/// Outcome of converting a single file inside [`convert_djvu_batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjvuBatchFileOutcome {
    /// Source DjVu file path.
    pub input: PathBuf,
    /// Destination file or directory path when conversion succeeded.
    pub output: Option<PathBuf>,
    /// Detailed conversion report when conversion succeeded.
    pub report: Option<DjvuConvertReport>,
    /// Error description when conversion failed.
    pub error: Option<String>,
}

/// Aggregate result returned by [`convert_djvu_batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DjvuBatchReport {
    /// Per-file conversion outcomes in processing order.
    pub outcomes: Vec<DjvuBatchFileOutcome>,
    /// Number of files that converted successfully.
    pub succeeded: usize,
    /// Number of files that failed.
    pub failed: usize,
}

// Compile-time checks: error and report types are Send + Sync + 'static.
const _: () = {
    const fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<DjvuConvertError>();
    assert_send_sync::<DjvuConvertOptions>();
    assert_send_sync::<DjvuConvertReport>();
    assert_send_sync::<DjvuBatchReport>();
};

// ============================================================================
// Resolved Preset & Internal Page Representation
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ResolvedPreset {
    mask_codec: MaskCodec,
    jbig2_mode: Jbig2Mode,
    jpeg_quality: u8,
    bg_max_dpi: Option<u32>,
    mask_max_dpi: Option<u32>,
    lossless_color: bool,
}

fn resolve_preset(options: &DjvuConvertOptions) -> Result<ResolvedPreset, DjvuConvertError> {
    if let DpiTarget::Fixed(dpi) = options.dpi
        && !(MIN_FIXED_DPI..=MAX_FIXED_DPI).contains(&dpi)
    {
        return Err(DjvuConvertError::InvalidOption(format!(
            "dpi target {dpi} is outside supported range {MIN_FIXED_DPI}..={MAX_FIXED_DPI}"
        )));
    }
    if let Some(q) = options.jpeg_quality
        && !(MIN_JPEG_QUALITY..=MAX_JPEG_QUALITY).contains(&q)
    {
        return Err(DjvuConvertError::InvalidOption(format!(
            "jpeg quality {q} is outside supported range {MIN_JPEG_QUALITY}..={MAX_JPEG_QUALITY}"
        )));
    }

    let base = match options.preset {
        DjvuPdfPreset::UltraSmall => ResolvedPreset {
            mask_codec: MaskCodec::Jbig2,
            jbig2_mode: Jbig2Mode::ExactSymbolDictionary,
            jpeg_quality: 55,
            bg_max_dpi: Some(100),
            mask_max_dpi: Some(300),
            lossless_color: false,
        },
        DjvuPdfPreset::Balanced => ResolvedPreset {
            mask_codec: MaskCodec::Jbig2,
            jbig2_mode: Jbig2Mode::ExactSymbolDictionary,
            jpeg_quality: 75,
            bg_max_dpi: Some(150),
            mask_max_dpi: Some(400),
            lossless_color: false,
        },
        DjvuPdfPreset::HighClarity => ResolvedPreset {
            mask_codec: MaskCodec::Jbig2,
            jbig2_mode: Jbig2Mode::LosslessGeneric,
            jpeg_quality: 90,
            bg_max_dpi: None,
            mask_max_dpi: Some(600),
            lossless_color: false,
        },
        DjvuPdfPreset::Lossless => ResolvedPreset {
            mask_codec: MaskCodec::CcittG4,
            jbig2_mode: Jbig2Mode::LosslessGeneric,
            jpeg_quality: 95,
            bg_max_dpi: None,
            mask_max_dpi: None,
            lossless_color: true,
        },
    };

    Ok(ResolvedPreset {
        mask_codec: options.mask_codec.unwrap_or(base.mask_codec),
        jbig2_mode: base.jbig2_mode,
        jpeg_quality: options.jpeg_quality.unwrap_or(base.jpeg_quality),
        bg_max_dpi: base.bg_max_dpi,
        mask_max_dpi: base.mask_max_dpi,
        lossless_color: base.lossless_color,
    })
}

/// Overlay word box in normalized display-page percentage coordinates (`0.0..=100.0`).
#[derive(Debug, Clone)]
struct OverlayWord {
    text: String,
    left_pct: f32,
    top_pct: f32,
    width_pct: f32,
    height_pct: f32,
}

/// Overlay link box in normalized display-page percentage coordinates (`0.0..=100.0`).
#[derive(Debug, Clone)]
struct OverlayLink {
    href: String,
    left_pct: f32,
    top_pct: f32,
    width_pct: f32,
    height_pct: f32,
}

/// Raster payload prepared for TIFF or image/archive encoders.
enum PreparedRaster {
    Bilevel(BilevelBitmap),
    Rgb8 {
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    },
}

/// All processed outputs for a single converted DjVu page.
struct ProcessedPage {
    /// Physical PDF spec (populated for `DjvuOutputFormat::Pdf`).
    pdf_spec: Option<MrcPageSpec>,
    /// Raster representation (populated for EPUB/CBZ/TIFF/PNG/JPEG/WebP).
    raster: Option<PreparedRaster>,
    /// Encoded image bytes and extension for PNG/JPEG/WebP/CBZ/EPUB.
    encoded_image: Option<(Vec<u8>, &'static str, &'static str)>,
    /// Effective output pixel width.
    out_width: u32,
    /// Effective output pixel height.
    out_height: u32,
    /// Effective output DPI.
    out_dpi: u32,
    /// Extracted or OCR plain text for this page.
    plain_text: String,
    /// Word overlays for fixed-layout EPUB.
    overlay_words: Vec<OverlayWord>,
    /// Link overlays for fixed-layout EPUB.
    overlay_links: Vec<OverlayLink>,
    /// Whether OCR executed on this page.
    ocred: bool,
    /// Whether this page used structured MRC layers (bilevel or compound).
    is_mrc: bool,
}

// ============================================================================
// Public Geometry Helper: Inverse-Rotated Deskew OCR Box Mapping
// ============================================================================

/// Inverse-rotates a recognized OCR bounding box `[x0, y0, x1, y1]` (top-down pixels in a
/// bitmap deskewed by `-skew_deg` around `(img_w / 2, img_h / 2)`) back onto the un-rotated
/// native page pixel coordinates, returning `([native_x0, native_y0, native_x1, native_y1], angle_deg)`.
///
/// The returned `angle_deg` is the counter-clockwise baseline rotation in PDF coordinates
/// (`-skew_deg` for non-zero skew, `0.0` when `skew_deg` is zero or non-finite).
#[must_use]
pub fn inverse_rotate_ocr_box(
    box_px: [f32; 4],
    img_w: f32,
    img_h: f32,
    skew_deg: f32,
) -> ([f32; 4], f32) {
    let x0 = box_px[0].min(box_px[2]);
    let y0 = box_px[1].min(box_px[3]);
    let x1 = box_px[0].max(box_px[2]);
    let y1 = box_px[1].max(box_px[3]);

    let max_w = img_w.max(0.0);
    let max_h = img_h.max(0.0);

    if !skew_deg.is_finite() || skew_deg.abs() < 1e-6 {
        return (
            [
                x0.clamp(0.0, max_w),
                y0.clamp(0.0, max_h),
                x1.clamp(0.0, max_w),
                y1.clamp(0.0, max_h),
            ],
            0.0,
        );
    }

    let cx = max_w * 0.5;
    let cy = max_h * 0.5;
    let (sin, cos) = skew_deg.to_radians().sin_cos();

    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for (px, py) in corners {
        let dx = px - cx;
        let dy = py - cy;
        let nx = dx * cos - dy * sin + cx;
        let ny = dx * sin + dy * cos + cy;
        min_x = min_x.min(nx);
        min_y = min_y.min(ny);
        max_x = max_x.max(nx);
        max_y = max_y.max(ny);
    }

    (
        [
            min_x.clamp(0.0, max_w),
            min_y.clamp(0.0, max_h),
            max_x.clamp(0.0, max_w),
            max_y.clamp(0.0, max_h),
        ],
        -skew_deg,
    )
}

/// Inverse-rotates a single top-down point `(px, py)` around `(img_w / 2, img_h / 2)` by `+skew_deg`.
fn inverse_rotate_point(px: f32, py: f32, img_w: f32, img_h: f32, skew_deg: f32) -> (f32, f32) {
    if !skew_deg.is_finite() || skew_deg.abs() < 1e-6 {
        return (px, py);
    }
    let cx = img_w * 0.5;
    let cy = img_h * 0.5;
    let (sin, cos) = skew_deg.to_radians().sin_cos();
    let dx = px - cx;
    let dy = py - cy;
    (dx * cos - dy * sin + cx, dx * sin + dy * cos + cy)
}

// ============================================================================
// Path Confinement, Atomic Writes, and Indirect Discovery
// ============================================================================

/// RAII cleanup guard that deletes an incomplete temporary file if dropped while active.
struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Atomically replaces `dest` with `tmp` without ever deleting `dest` first.
#[cfg(windows)]
fn replace_file_atomic(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    let src: Vec<u16> = tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst: Vec<u16> = dest
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `src` and `dst` are valid NUL-terminated UTF-16 buffers that outlive the call.
    let ok = unsafe {
        MoveFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Atomically replaces `dest` with `tmp`.
#[cfg(not(windows))]
fn replace_file_atomic(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    fs::rename(tmp, dest)
}

/// Atomically writes `bytes` to `dest` via a unique sibling `.tmp` file with RAII cleanup.
fn write_file_atomic(
    dest: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<(), DjvuConvertError> {
    check_cancelled(cancel)?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let stem = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output");
    let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));
    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
    }

    check_cancelled(cancel)?;

    // Once the temp file is durably written and synced, never delete `dest` beforehand and never
    // delete `tmp_path` if the atomic replace fails, so neither the old nor new file is lost.
    guard.disarm();
    replace_file_atomic(&tmp_path, dest)?;
    Ok(())
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), DjvuConvertError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(DjvuConvertError::Cancelled);
    }
    Ok(())
}

/// Canonicalizes `allowed_root` and checks that an existing filesystem path resides inside it.
fn confine_existing_path(path: &Path, canon_root: &Path) -> Result<PathBuf, DjvuConvertError> {
    let canon = fs::canonicalize(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            DjvuConvertError::Io(err)
        } else {
            DjvuConvertError::PathTraversal(format!(
                "cannot resolve '{}' within allowed root: {err}",
                path.display()
            ))
        }
    })?;
    if !canon.starts_with(canon_root) {
        return Err(DjvuConvertError::PathTraversal(format!(
            "'{}' escapes allowed root '{}'",
            path.display(),
            canon_root.display()
        )));
    }
    Ok(canon)
}

/// Checks that a possibly non-existent output path cannot escape `canon_root`.
fn confine_output_path(path: &Path, canon_root: &Path) -> Result<(), DjvuConvertError> {
    let mut current = path.to_path_buf();
    let mut tail_components = Vec::new();

    while !current.exists() {
        let Some(name) = current.file_name() else {
            break;
        };
        tail_components.push(name.to_os_string());
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => current = parent.to_path_buf(),
            _ => {
                current = PathBuf::from(".");
                break;
            }
        }
    }

    // Reject explicit parent-dir traversal in the original output path when traversing above root.
    let canon_base = fs::canonicalize(&current).map_err(|err| {
        DjvuConvertError::PathTraversal(format!(
            "cannot resolve output ancestor '{}': {err}",
            current.display()
        ))
    })?;
    if !canon_base.starts_with(canon_root) {
        return Err(DjvuConvertError::PathTraversal(format!(
            "output '{}' escapes allowed root '{}'",
            path.display(),
            canon_root.display()
        )));
    }

    let mut rebuilt = canon_base;
    for part in tail_components.into_iter().rev() {
        let part_path = Path::new(&part);
        if part_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(DjvuConvertError::PathTraversal(format!(
                "unsafe component in output path '{}'",
                path.display()
            )));
        }
        rebuilt.push(part);
    }

    if !rebuilt.starts_with(canon_root) {
        return Err(DjvuConvertError::PathTraversal(format!(
            "output '{}' escapes allowed root '{}'",
            path.display(),
            canon_root.display()
        )));
    }
    Ok(())
}

/// Validates an untrusted indirect `DIRM`/`INCL` component name and resolves it within `base_dir`
/// (and `canon_root` when confinement is enabled).
fn resolve_indirect_component_path(
    base_dir: &Path,
    component_name: &str,
    canon_root: Option<&Path>,
) -> Result<PathBuf, DjvuConvertError> {
    if component_name.is_empty() || component_name.contains('\0') {
        return Err(DjvuConvertError::PathTraversal(
            "empty or NUL-containing indirect component name".to_owned(),
        ));
    }
    if component_name.starts_with('/') || component_name.starts_with('\\') {
        return Err(DjvuConvertError::PathTraversal(format!(
            "absolute indirect component name '{component_name}'"
        )));
    }
    let rel = Path::new(component_name);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(DjvuConvertError::PathTraversal(format!(
            "indirect component '{component_name}' contains forbidden traversal segments"
        )));
    }
    // Also reject Windows backslash traversal segments on any platform.
    if component_name
        .split(['/', '\\'])
        .any(|seg| seg == ".." || seg.contains(':'))
    {
        return Err(DjvuConvertError::PathTraversal(format!(
            "indirect component '{component_name}' contains forbidden path syntax"
        )));
    }

    let candidate = base_dir.join(rel);
    if let Some(root) = canon_root {
        confine_existing_path(&candidate, root)
    } else {
        Ok(candidate)
    }
}

/// Returns `true` if `path` has a `.djvu` or `.djv` file extension (case-insensitive).
fn is_djvu_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("djvu") || e.eq_ignore_ascii_case("djv"))
}

/// Extracts indirect `DIRM` component names from raw DjVu bytes if `data` is an indirect
/// `FORM:DJVM` index; returns `None` for single-page, bundled, or non-DjVu inputs.
fn extract_indirect_dirm_components(data: &[u8]) -> Option<Vec<String>> {
    let form = djvu_rs::iff::parse_form(data).ok()?;
    if &form.form_type != b"DJVM" {
        return None;
    }
    let dirm = form.chunks.iter().find(|c| &c.id == b"DIRM")?.data;
    if dirm.len() < 3 {
        return None;
    }
    let is_bundled = (dirm[0] >> 7) != 0;
    if is_bundled {
        return None;
    }
    let nfiles = u16::from_be_bytes([dirm[1], dirm[2]]) as usize;
    let meta = djvu_rs::bzz_new::bzz_decode(&dirm[3..]).ok()?;

    let flags_start = nfiles.checked_mul(3)?;
    let flags_end = flags_start.checked_add(nfiles)?;
    let flags = meta.get(flags_start..flags_end)?;

    let mut pos = flags_end;
    let mut names = Vec::with_capacity(nfiles);
    for &flag in flags {
        let id = read_null_terminated_utf8(&meta, &mut pos)?;
        if (flag & 0x80) != 0 {
            let _ = read_null_terminated_utf8(&meta, &mut pos)?;
        }
        if (flag & 0x40) != 0 {
            let _ = read_null_terminated_utf8(&meta, &mut pos)?;
        }
        names.push(id);
    }
    Some(names)
}

fn read_null_terminated_utf8(data: &[u8], pos: &mut usize) -> Option<String> {
    let start = *pos;
    let rel_nul = data.get(start..)?.iter().position(|&b| b == 0)?;
    let end = start + rel_nul;
    let text = std::str::from_utf8(data.get(start..end)?).ok()?.to_owned();
    *pos = end + 1;
    Some(text)
}

fn collect_djvu_files_in_dir(
    dir: &Path,
    recursive: bool,
    canon_root: Option<&Path>,
    out: &mut Vec<PathBuf>,
) -> Result<(), DjvuConvertError> {
    if let Some(root) = canon_root {
        confine_existing_path(dir, root)?;
    }

    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            if recursive {
                if let Some(root) = canon_root {
                    confine_existing_path(&path, root)?;
                }
                collect_djvu_files_in_dir(&path, true, canon_root, out)?;
            }
        } else if path.is_file() && is_djvu_path(&path) {
            if let Some(root) = canon_root {
                confine_existing_path(&path, root)?;
            }
            out.push(path);
        }
    }
    Ok(())
}

fn normalized_identity_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn discover_djvu_inputs_confined(
    inputs: &[PathBuf],
    recursive: bool,
    canon_root: Option<&Path>,
) -> Result<Vec<PathBuf>, DjvuConvertError> {
    let mut candidates = Vec::new();
    for input in inputs {
        if let Some(root) = canon_root {
            confine_existing_path(input, root)?;
        }
        let meta = fs::metadata(input)?;
        if meta.is_dir() {
            collect_djvu_files_in_dir(input, recursive, canon_root, &mut candidates)?;
        } else if meta.is_file() {
            candidates.push(input.clone());
        }
    }

    // Deduplicate candidate paths while preserving deterministic order.
    candidates.sort();
    let mut seen_keys = HashSet::new();
    let mut unique_candidates = Vec::with_capacity(candidates.len());
    for path in candidates {
        let key = normalized_identity_path(&path);
        if seen_keys.insert(key) {
            unique_candidates.push(path);
        }
    }

    // Inspect each candidate for indirect FORM:DJVM DIRM component references.
    let mut skipped_components: HashSet<PathBuf> = HashSet::new();
    for path in &unique_candidates {
        if let Some(root) = canon_root {
            confine_existing_path(path, root)?;
        }
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        let Some(component_names) = extract_indirect_dirm_components(&bytes) else {
            continue;
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let self_key = normalized_identity_path(path);
        for name in component_names {
            if let Ok(comp_path) = resolve_indirect_component_path(parent, &name, canon_root) {
                let comp_key = normalized_identity_path(&comp_path);
                if comp_key != self_key {
                    skipped_components.insert(comp_key);
                }
            }
        }
    }

    let filtered = unique_candidates
        .into_iter()
        .filter(|path| !skipped_components.contains(&normalized_identity_path(path)))
        .collect();
    Ok(filtered)
}

/// Discovers `.djvu`/`.djv` input files from files or directories (`recursive = false` for top-level),
/// automatically skipping sibling component files referenced by indirect `FORM:DJVM` `DIRM` indices.
///
/// # Errors
///
/// Returns [`DjvuConvertError::Io`] if any input path does not exist or cannot be read.
pub fn discover_djvu_inputs(
    inputs: &[PathBuf],
    recursive: bool,
) -> Result<Vec<PathBuf>, DjvuConvertError> {
    discover_djvu_inputs_confined(inputs, recursive, None)
}

// ============================================================================
// Document Loading (Single-Page, Bundled, and Confined Indirect Multi-File)
// ============================================================================

struct LoadedDjvu {
    doc: DjVuDocument,
    total_input_bytes: u64,
}

fn load_djvu_document(
    input: &Path,
    canon_root: Option<&Path>,
) -> Result<LoadedDjvu, DjvuConvertError> {
    if let Some(root) = canon_root {
        confine_existing_path(input, root)?;
    }

    let raw_bytes = fs::read(input)?;
    let input_dir = input
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let extra_bytes = AtomicU64::new(0);
    let captured_error: Mutex<Option<DjvuConvertError>> = Mutex::new(None);
    let visited_components: Mutex<HashSet<PathBuf>> = Mutex::new(HashSet::new());

    let resolver = |name: &str| -> Result<Vec<u8>, DocError> {
        let resolved = match resolve_indirect_component_path(&input_dir, name, canon_root) {
            Ok(p) => p,
            Err(err) => {
                if let Ok(mut slot) = captured_error.lock()
                    && slot.is_none()
                {
                    *slot = Some(err);
                }
                return Err(DocError::IndirectResolve(name.to_owned()));
            }
        };
        match fs::read(&resolved) {
            Ok(bytes) => {
                if let Ok(mut visited) = visited_components.lock()
                    && visited.insert(resolved)
                {
                    extra_bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                Ok(bytes)
            }
            Err(err) => {
                if let Ok(mut slot) = captured_error.lock()
                    && slot.is_none()
                {
                    *slot = Some(DjvuConvertError::Io(err));
                }
                Err(DocError::IndirectResolve(name.to_owned()))
            }
        }
    };

    let parse_result = DjVuDocument::parse_with_resolver(&raw_bytes, Some(resolver));

    // Propagate any path traversal or I/O error captured inside the indirect resolver first,
    // because djvu-rs wraps resolver errors in DocError::IndirectResolve or ignores INCL failures.
    if let Ok(mut slot) = captured_error.lock()
        && let Some(err) = slot.take()
    {
        return Err(err);
    }

    let doc = parse_result.map_err(|err| DjvuConvertError::Decode(err.to_string()))?;
    if doc.page_count() == 0 {
        return Err(DjvuConvertError::Decode(
            "djvu document contains zero pages".to_owned(),
        ));
    }

    Ok(LoadedDjvu {
        doc,
        total_input_bytes: raw_bytes.len() as u64 + extra_bytes.load(Ordering::Relaxed),
    })
}

// ============================================================================
// Image Scaling & Compositing Helpers
// ============================================================================

/// Scales an interleaved 8-bit RGB image using area-averaging when downscaling and bilinear
/// interpolation when upscaling.
fn scale_rgb_image(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }
    if src_w == 0 || src_h == 0 || src.len() < (src_w as usize) * (src_h as usize) * 3 {
        return vec![255u8; (dst_w as usize) * (dst_h as usize) * 3];
    }

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 3];
    let scale_x = f64::from(src_w) / f64::from(dst_w);
    let scale_y = f64::from(src_h) / f64::from(dst_h);

    if scale_x > 1.0 || scale_y > 1.0 {
        // Area box-averaging for downscaling.
        for dy in 0..dst_h {
            let sy0 = ((f64::from(dy) * scale_y).floor() as u32).min(src_h - 1);
            let sy1 = ((f64::from(dy + 1) * scale_y).ceil() as u32).clamp(sy0 + 1, src_h);
            for dx in 0..dst_w {
                let sx0 = ((f64::from(dx) * scale_x).floor() as u32).min(src_w - 1);
                let sx1 = ((f64::from(dx + 1) * scale_x).ceil() as u32).clamp(sx0 + 1, src_w);

                let mut r_sum = 0u64;
                let mut g_sum = 0u64;
                let mut b_sum = 0u64;
                let mut count = 0u64;

                for sy in sy0..sy1 {
                    let row_off = (sy as usize) * (src_w as usize);
                    for sx in sx0..sx1 {
                        let idx = (row_off + (sx as usize)) * 3;
                        r_sum += u64::from(src[idx]);
                        g_sum += u64::from(src[idx + 1]);
                        b_sum += u64::from(src[idx + 2]);
                        count += 1;
                    }
                }
                let denom = count.max(1);
                let dst_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 3;
                out[dst_idx] = ((r_sum + denom / 2) / denom) as u8;
                out[dst_idx + 1] = ((g_sum + denom / 2) / denom) as u8;
                out[dst_idx + 2] = ((b_sum + denom / 2) / denom) as u8;
            }
        }
    } else {
        // Bilinear interpolation for upscaling or 1:1 along one axis.
        for dy in 0..dst_h {
            let fy = ((f64::from(dy) + 0.5) * scale_y - 0.5).clamp(0.0, f64::from(src_h - 1));
            let y0 = fy.floor() as u32;
            let y1 = (y0 + 1).min(src_h - 1);
            let wy = fy - f64::from(y0);
            let inv_wy = 1.0 - wy;

            for dx in 0..dst_w {
                let fx = ((f64::from(dx) + 0.5) * scale_x - 0.5).clamp(0.0, f64::from(src_w - 1));
                let x0 = fx.floor() as u32;
                let x1 = (x0 + 1).min(src_w - 1);
                let wx = fx - f64::from(x0);
                let inv_wx = 1.0 - wx;

                let i00 = ((y0 as usize) * (src_w as usize) + (x0 as usize)) * 3;
                let i10 = ((y0 as usize) * (src_w as usize) + (x1 as usize)) * 3;
                let i01 = ((y1 as usize) * (src_w as usize) + (x0 as usize)) * 3;
                let i11 = ((y1 as usize) * (src_w as usize) + (x1 as usize)) * 3;

                let dst_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 3;
                for c in 0..3 {
                    let top = f64::from(src[i00 + c]) * inv_wx + f64::from(src[i10 + c]) * wx;
                    let bot = f64::from(src[i01 + c]) * inv_wx + f64::from(src[i11 + c]) * wx;
                    let val = (top * inv_wy + bot * wy).round().clamp(0.0, 255.0);
                    out[dst_idx + c] = val as u8;
                }
            }
        }
    }

    out
}

/// Scales a 1-bit [`BilevelBitmap`] using area-thresholding when downscaling and nearest-neighbor
/// sampling when upscaling.
fn scale_bilevel_bitmap(
    src: &BilevelBitmap,
    dst_w: u32,
    dst_h: u32,
) -> Result<BilevelBitmap, DjvuConvertError> {
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);
    if src.width() == dst_w && src.height() == dst_h {
        return Ok(src.clone());
    }
    let mut dst = BilevelBitmap::new_white(dst_w, dst_h)
        .map_err(|err| DjvuConvertError::Encode(err.to_string()))?;

    let src_w = src.width();
    let src_h = src.height();
    let scale_x = f64::from(src_w) / f64::from(dst_w);
    let scale_y = f64::from(src_h) / f64::from(dst_h);

    if scale_x > 1.0 || scale_y > 1.0 {
        for dy in 0..dst_h {
            let sy0 = ((f64::from(dy) * scale_y).floor() as u32).min(src_h - 1);
            let sy1 = ((f64::from(dy + 1) * scale_y).ceil() as u32).clamp(sy0 + 1, src_h);
            for dx in 0..dst_w {
                let sx0 = ((f64::from(dx) * scale_x).floor() as u32).min(src_w - 1);
                let sx1 = ((f64::from(dx + 1) * scale_x).ceil() as u32).clamp(sx0 + 1, src_w);
                let mut ink = 0u32;
                let mut total = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        if src.get_pixel(sx, sy) {
                            ink += 1;
                        }
                        total += 1;
                    }
                }
                // Preserve thin strokes (ink >= 35% of footprint).
                if ink.saturating_mul(100) >= total.saturating_mul(35) {
                    dst.set_pixel(dx, dy, true);
                }
            }
        }
    } else {
        for dy in 0..dst_h {
            let sy = ((f64::from(dy) * scale_y).floor() as u32).min(src_h - 1);
            for dx in 0..dst_w {
                let sx = ((f64::from(dx) * scale_x).floor() as u32).min(src_w - 1);
                if src.get_pixel(sx, sy) {
                    dst.set_pixel(dx, dy, true);
                }
            }
        }
    }

    Ok(dst)
}

/// Composites display-oriented [`DecodedMrcLayers`] into a flat interleaved RGB8 buffer at `(dst_w, dst_h)`.
fn composite_mrc_layers_to_rgb(layers: &DecodedMrcLayers, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let w = layers.width.max(1);
    let h = layers.height.max(1);

    let mut rgb = if let Some((bg_w, bg_h, bg_rgb)) = &layers.bg_rgb {
        scale_rgb_image(bg_rgb, *bg_w, *bg_h, w, h)
    } else {
        vec![255u8; (w as usize) * (h as usize) * 3]
    };

    if let Some(mask) = &layers.mask {
        let mw = mask.width.min(w);
        let mh = mask.height.min(h);
        match &layers.fg {
            DecodedForeground::UniformRgb(ink) => {
                for y in 0..mh {
                    let row_off = (y as usize) * (w as usize);
                    for x in 0..mw {
                        if mask.get(x, y) {
                            let idx = (row_off + (x as usize)) * 3;
                            rgb[idx..idx + 3].copy_from_slice(ink);
                        }
                    }
                }
            }
            DecodedForeground::ImageRgb {
                width: fg_w,
                height: fg_h,
                rgb: fg_rgb,
            } => {
                let fg_w = (*fg_w).max(1);
                let fg_h = (*fg_h).max(1);
                let expected = (fg_w as usize) * (fg_h as usize) * 3;
                if fg_rgb.len() >= expected {
                    for y in 0..mh {
                        let fy = ((u64::from(y) * u64::from(fg_h)) / u64::from(h))
                            .min(u64::from(fg_h - 1)) as usize;
                        let row_off = (y as usize) * (w as usize);
                        let fg_row_off = fy * (fg_w as usize);
                        for x in 0..mw {
                            if mask.get(x, y) {
                                let fx = ((u64::from(x) * u64::from(fg_w)) / u64::from(w))
                                    .min(u64::from(fg_w - 1))
                                    as usize;
                                let src_idx = (fg_row_off + fx) * 3;
                                let dst_idx = (row_off + (x as usize)) * 3;
                                rgb[dst_idx..dst_idx + 3]
                                    .copy_from_slice(&fg_rgb[src_idx..src_idx + 3]);
                            }
                        }
                    }
                }
            }
        }
    }

    if dst_w != w || dst_h != h {
        scale_rgb_image(&rgb, w, h, dst_w, dst_h)
    } else {
        rgb
    }
}

/// Computes target `(width, height, effective_dpi)` for a page given native dimensions, native DPI,
/// and `DpiTarget`.
fn compute_target_dimensions(
    native_w: u32,
    native_h: u32,
    native_dpi: u32,
    dpi_target: DpiTarget,
) -> (u32, u32, u32) {
    match dpi_target {
        DpiTarget::Native => (native_w.max(1), native_h.max(1), native_dpi),
        DpiTarget::Fixed(target_dpi) => {
            if target_dpi == native_dpi {
                (native_w.max(1), native_h.max(1), native_dpi)
            } else {
                let w = ((f64::from(native_w) * f64::from(target_dpi)) / f64::from(native_dpi))
                    .round()
                    .max(1.0) as u32;
                let h = ((f64::from(native_h) * f64::from(target_dpi)) / f64::from(native_dpi))
                    .round()
                    .max(1.0) as u32;
                (w, h, target_dpi)
            }
        }
    }
}

// ============================================================================
// DjVu Text, Link, Bookmark, and Metadata Mapping
// ============================================================================

fn page_native_dpi(page: &DjVuPage) -> u32 {
    let raw = u32::from(page.dpi());
    if raw == 0 { DEFAULT_DJVU_DPI } else { raw }
}

fn page_display_size(page: &DjVuPage) -> (u32, u32) {
    let w = u32::from(page.width()).max(1);
    let h = u32::from(page.height()).max(1);
    match page.rotation() {
        djvu_rs::Rotation::Cw90 | djvu_rs::Rotation::Ccw90 => (h, w),
        djvu_rs::Rotation::None | djvu_rs::Rotation::Rot180 => (w, h),
    }
}

/// Extracts display-oriented DjVu text words and full plain text from `page`.
fn extract_djvu_text_words(
    page: &DjVuPage,
    disp_w: u32,
    disp_h: u32,
    native_dpi: u32,
) -> (Vec<MrcTextWord>, Vec<OverlayWord>, String) {
    let Ok(Some(layer)) = page.text_layer() else {
        return (Vec::new(), Vec::new(), String::new());
    };
    let rotated: TextLayer = layer.transform(
        u32::from(page.width()),
        u32::from(page.height()),
        page.rotation(),
        disp_w,
        disp_h,
    );

    let dpi_f = native_dpi as f32;
    let page_w_pt = (disp_w as f32) * 72.0 / dpi_f;
    let page_h_pt = (disp_h as f32) * 72.0 / dpi_f;
    let mut leaves: Vec<(DjvuTextRect, String)> = Vec::new();
    for zone in &rotated.zones {
        collect_leaf_zones(zone, &mut leaves);
    }

    let mut pdf_words = Vec::new();
    let mut overlay_words = Vec::new();

    let push_word = |r: &DjvuTextRect,
                     word_text: &str,
                     pdf_words: &mut Vec<MrcTextWord>,
                     overlay_words: &mut Vec<OverlayWord>| {
        let trimmed = word_text.trim();
        if trimmed.is_empty() || r.width == 0 || r.height == 0 {
            return;
        }
        let x_pt = (r.x as f32) * 72.0 / dpi_f;
        let width_pt = (r.width as f32) * 72.0 / dpi_f;
        let height_pt = (r.height as f32) * 72.0 / dpi_f;
        let y_pt = page_h_pt - ((r.y + r.height) as f32) * 72.0 / dpi_f;
        if width_pt > 0.0 && height_pt > 0.0 {
            pdf_words.push(MrcTextWord {
                text: trimmed.to_owned(),
                x_pt: x_pt.clamp(0.0, page_w_pt),
                y_pt: y_pt.clamp(0.0, page_h_pt),
                width_pt: width_pt.max(1.0),
                height_pt: height_pt.max(1.0),
                angle_deg: 0.0,
            });
            overlay_words.push(OverlayWord {
                text: trimmed.to_owned(),
                left_pct: ((r.x as f32) / (disp_w.max(1) as f32) * 100.0).clamp(0.0, 100.0),
                top_pct: ((r.y as f32) / (disp_h.max(1) as f32) * 100.0).clamp(0.0, 100.0),
                width_pct: ((r.width as f32) / (disp_w.max(1) as f32) * 100.0).clamp(0.1, 100.0),
                height_pct: ((r.height as f32) / (disp_h.max(1) as f32) * 100.0).clamp(0.1, 100.0),
            });
        }
    };

    for (rect, text) in &leaves {
        push_word(rect, text, &mut pdf_words, &mut overlay_words);
    }

    // Fallback when a TXTa/TXTz chunk stores plain text without any zone tree.
    if pdf_words.is_empty() && !rotated.text.trim().is_empty() {
        let tokens: Vec<&str> = rotated.text.split_whitespace().collect();
        let count = tokens.len().max(1) as f32;
        let word_h_pt = (page_h_pt * 0.04).clamp(6.0, 18.0);
        let slot_w_pt = (page_w_pt * 0.85 / count).max(4.0);
        for (idx, token) in tokens.into_iter().enumerate() {
            let x_pt = page_w_pt * 0.05 + (idx as f32) * slot_w_pt;
            let y_pt = (page_h_pt * 0.85).max(word_h_pt);
            pdf_words.push(MrcTextWord {
                text: token.to_owned(),
                x_pt,
                y_pt,
                width_pt: (slot_w_pt * 0.9).max(2.0),
                height_pt: word_h_pt,
                angle_deg: 0.0,
            });
            overlay_words.push(OverlayWord {
                text: token.to_owned(),
                left_pct: (x_pt / page_w_pt.max(1.0) * 100.0).clamp(0.0, 99.0),
                top_pct: 10.0,
                width_pct: ((slot_w_pt * 0.9) / page_w_pt.max(1.0) * 100.0).clamp(0.5, 100.0),
                height_pct: 4.0,
            });
        }
    }

    (pdf_words, overlay_words, rotated.text)
}

fn collect_leaf_zones(zone: &TextZone, out: &mut Vec<(DjvuTextRect, String)>) {
    let is_leaf = matches!(zone.kind, TextZoneKind::Word | TextZoneKind::Character)
        || zone.children.is_empty();
    if is_leaf {
        if zone.rect.width > 0 && zone.rect.height > 0 {
            out.push((zone.rect.clone(), zone.text.clone()));
        }
    } else {
        for child in &zone.children {
            collect_leaf_zones(child, out);
        }
    }
}

/// Resolves a DjVu internal URL (`#1`, `#page1`, `#page_1`, `#+1`, `#-1`) to a 0-based source
/// page index when possible.
fn resolve_djvu_internal_page(url: &str, total_source_pages: usize) -> Option<usize> {
    let stripped = url.trim().strip_prefix('#')?;
    if let Some(rest) = stripped.strip_prefix("page") {
        let digits = rest.trim_start_matches('_');
        if let Ok(n) = digits.parse::<usize>()
            && n >= 1
            && n <= total_source_pages
        {
            return Some(n - 1);
        }
    }
    if let Ok(n) = stripped.parse::<i64>()
        && n >= 1
        && (n as usize) <= total_source_pages
    {
        return Some((n as usize) - 1);
    }
    None
}

/// Computes the un-rotated bottom-left DjVu bounding box `[x0, y0, x1, y1]` for an annotation shape.
fn shape_djvu_bbox(shape: &Shape) -> Option<[u32; 4]> {
    match shape {
        Shape::Rect(r) | Shape::Oval(r) | Shape::Text(r) => {
            if r.width == 0 || r.height == 0 {
                return None;
            }
            Some([
                r.x,
                r.y,
                r.x.saturating_add(r.width),
                r.y.saturating_add(r.height),
            ])
        }
        Shape::Poly(points) => {
            if points.is_empty() {
                return None;
            }
            let mut min_x = u32::MAX;
            let mut min_y = u32::MAX;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            for &(px, py) in points {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
            }
            Some([min_x, min_y, max_x, max_y])
        }
        Shape::Line(x1, y1, x2, y2) => Some([
            (*x1).min(*x2),
            (*y1).min(*y2),
            (*x1).max(*x2),
            (*y1).max(*y2),
        ]),
    }
}

/// Extracts rotation-aware PDF link annotations and fixed-layout EPUB overlay links for `page`.
fn extract_djvu_links(
    page: &DjVuPage,
    disp_w: u32,
    disp_h: u32,
    native_dpi: u32,
    total_source_pages: usize,
    source_to_out: &BTreeMap<usize, usize>,
) -> (Vec<MrcLinkAnnot>, Vec<OverlayLink>) {
    let Ok(hyperlinks) = page.hyperlinks() else {
        return (Vec::new(), Vec::new());
    };
    let page_w = u32::from(page.width()).max(1);
    let page_h = u32::from(page.height()).max(1);
    let dpi_f = native_dpi as f32;
    let page_h_pt = (disp_h as f32) * 72.0 / dpi_f;

    let mut pdf_links = Vec::new();
    let mut overlay_links = Vec::new();

    for link in hyperlinks {
        if link.url.is_empty() {
            continue;
        }
        let Some([bx0, by0, bx1, by1]) = shape_djvu_bbox(&link.shape) else {
            continue;
        };
        let tl_rect = DjvuTextRect {
            x: bx0,
            y: page_h.saturating_sub(by1),
            width: bx1.saturating_sub(bx0),
            height: by1.saturating_sub(by0),
        };
        let rot = tl_rect.rotate(page_w, page_h, page.rotation());
        if rot.width == 0 || rot.height == 0 {
            continue;
        }

        let x0_pt = (rot.x as f32) * 72.0 / dpi_f;
        let x1_pt = ((rot.x + rot.width) as f32) * 72.0 / dpi_f;
        let y0_pt = page_h_pt - ((rot.y + rot.height) as f32) * 72.0 / dpi_f;
        let y1_pt = page_h_pt - (rot.y as f32) * 72.0 / dpi_f;

        let (target, epub_href) =
            if let Some(src_idx) = resolve_djvu_internal_page(&link.url, total_source_pages) {
                if let Some(&out_idx) = source_to_out.get(&src_idx) {
                    (
                        MrcLinkTarget::Page(out_idx),
                        format!("page-{:04}.xhtml", out_idx + 1),
                    )
                } else {
                    continue;
                }
            } else {
                (MrcLinkTarget::Uri(link.url.clone()), link.url.clone())
            };

        pdf_links.push(MrcLinkAnnot {
            rect_pt: [x0_pt, y0_pt, x1_pt, y1_pt],
            target,
        });
        overlay_links.push(OverlayLink {
            href: epub_href,
            left_pct: ((rot.x as f32) / (disp_w as f32) * 100.0).clamp(0.0, 100.0),
            top_pct: ((rot.y as f32) / (disp_h as f32) * 100.0).clamp(0.0, 100.0),
            width_pct: ((rot.width as f32) / (disp_w as f32) * 100.0).clamp(0.1, 100.0),
            height_pct: ((rot.height as f32) / (disp_h as f32) * 100.0).clamp(0.1, 100.0),
        });
    }

    (pdf_links, overlay_links)
}

fn convert_bookmarks(
    bookmarks: &[DjVuBookmark],
    total_source_pages: usize,
    source_to_out: &BTreeMap<usize, usize>,
) -> Vec<MrcOutlineNode> {
    bookmarks
        .iter()
        .map(|bm| {
            let page_index = resolve_djvu_internal_page(&bm.url, total_source_pages)
                .and_then(|src| source_to_out.get(&src).copied());
            MrcOutlineNode {
                title: bm.title.clone(),
                page_index,
                children: convert_bookmarks(&bm.children, total_source_pages, source_to_out),
            }
        })
        .collect()
}

fn extract_metadata(doc: &DjVuDocument, input: &Path) -> MrcDocMetadata {
    let mut meta = MrcDocMetadata::default();
    if let Ok(Some(djvu_meta)) = doc.metadata() {
        meta.title = djvu_meta.title;
        meta.author = djvu_meta.author;
        meta.subject = djvu_meta.subject;
        meta.keywords = djvu_meta.keywords;
    }
    if meta.title.as_deref().is_none_or(|t| t.trim().is_empty())
        && let Some(stem) = input.file_stem().and_then(|s| s.to_str())
    {
        meta.title = Some(stem.to_owned());
    }
    meta
}

// ============================================================================
// OCR Execution with Inverse-Rotated Deskew (Non-Mutating on MRC Layers)
// ============================================================================

fn build_ocr_engine(options: &DjvuConvertOptions) -> Box<dyn OcrEngine> {
    match &options.ocr_backend {
        DjvuOcrBackend::Auto => Box::new(AutoOcrEngine::with_discovered(
            options.ocr_tesseract_path.as_deref(),
            None,
        )),
        DjvuOcrBackend::Tesseract => {
            if let Some(custom) = options.ocr_tesseract_path.as_deref() {
                if let Some((exe, tessdata)) = resolve_tesseract_in_path(custom) {
                    Box::new(TesseractCliEngine {
                        executable: exe,
                        tessdata_dir: tessdata,
                    })
                } else {
                    Box::new(TesseractCliEngine::new(custom))
                }
            } else {
                let status = discover_tesseract(None, None);
                if let Some(exe) = status.executable {
                    Box::new(TesseractCliEngine {
                        executable: exe,
                        tessdata_dir: status.tessdata_dir,
                    })
                } else {
                    Box::new(TesseractCliEngine::default())
                }
            }
        }
        DjvuOcrBackend::Windows => Box::new(WindowsOcrEngine::new()),
        DjvuOcrBackend::Test(text) => Box::new(DeterministicTestEngine::with_text(text)),
    }
}

struct PageOcrRequest<'a> {
    page_index: usize,
    rgb: Vec<u8>,
    img_w: u32,
    img_h: u32,
    page_width_pt: f32,
    page_height_pt: f32,
    ocr_dpi: u32,
    languages: &'a [String],
}

/// Runs OCR on a temporary deskewed RGB8 copy of the page and maps recognized words back onto
/// the un-rotated native page coordinate space using [`inverse_rotate_ocr_box`].
fn run_page_ocr(
    engine: &dyn OcrEngine,
    req: PageOcrRequest<'_>,
) -> Result<(Vec<MrcTextWord>, Vec<OverlayWord>, String), DjvuConvertError> {
    let raw_input = PageImageInput {
        page_index: req.page_index,
        width: req.img_w,
        height: req.img_h,
        format: PixelFormat::Rgb8,
        pixels: req.rgb,
        page_width_pts: req.page_width_pt,
        page_height_pts: req.page_height_pt,
        dpi: req.ocr_dpi,
    };

    // Deskew once here on the temporary OCR bitmap, leaving all MRC layers untouched.
    let (deskewed, detected_skew) = preprocess_image(
        &raw_input,
        &PreprocessConfig {
            deskew: DeskewMode::Auto,
            binarize: BinarizeMode::None,
            denoise: DenoiseMode::None,
        },
    );
    let applied_skew = if detected_skew.abs() >= PREPROCESS_DESKEW_THRESHOLD_DEG {
        detected_skew
    } else {
        0.0
    };

    let ocr_cfg = OcrConfig {
        languages: if req.languages.is_empty() {
            vec!["eng".to_owned()]
        } else {
            req.languages.to_vec()
        },
        dpi: req.ocr_dpi,
        preprocess: PreprocessConfig {
            deskew: DeskewMode::Disabled,
            binarize: BinarizeMode::None,
            denoise: DenoiseMode::None,
        },
        ..OcrConfig::default()
    };

    let result = engine
        .recognize_page(&deskewed, &ocr_cfg)
        .map_err(|err| DjvuConvertError::Ocr(err.to_string()))?;

    let ocr_w = (result.image_width.max(1)) as f32;
    let ocr_h = (result.image_height.max(1)) as f32;

    // Guard synthetic test engines whose fixed pixel coords may exceed narrow synthetic pages.
    let coord_w = result
        .words
        .iter()
        .map(|w| w.right_px)
        .fold(ocr_w, f32::max)
        .max(1.0);
    let coord_h = result
        .words
        .iter()
        .map(|w| w.bottom_px)
        .fold(ocr_h, f32::max)
        .max(1.0);

    let sx = req.page_width_pt / coord_w;
    let sy = req.page_height_pt / coord_h;

    let mut pdf_words = Vec::with_capacity(result.words.len());
    let mut overlay_words = Vec::with_capacity(result.words.len());

    for word in &result.words {
        let trimmed = word.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (native_box, angle_deg) = inverse_rotate_ocr_box(
            [word.left_px, word.top_px, word.right_px, word.bottom_px],
            coord_w,
            coord_h,
            applied_skew,
        );

        let (x_pt, y_pt, width_pt, height_pt) = if angle_deg.abs() > 1e-6 {
            let (bl_x, bl_y) =
                inverse_rotate_point(word.left_px, word.bottom_px, coord_w, coord_h, applied_skew);
            let w_pt = ((word.right_px - word.left_px).abs() * sx).max(1.0);
            let h_pt = ((word.bottom_px - word.top_px).abs() * sy).max(1.0);
            (
                (bl_x * sx).clamp(0.0, req.page_width_pt),
                (req.page_height_pt - bl_y * sy).clamp(0.0, req.page_height_pt),
                w_pt,
                h_pt,
            )
        } else {
            let w_pt = ((native_box[2] - native_box[0]) * sx).max(1.0);
            let h_pt = ((native_box[3] - native_box[1]) * sy).max(1.0);
            (
                (native_box[0] * sx).clamp(0.0, req.page_width_pt),
                (req.page_height_pt - native_box[3] * sy).clamp(0.0, req.page_height_pt),
                w_pt,
                h_pt,
            )
        };

        pdf_words.push(MrcTextWord {
            text: trimmed.to_owned(),
            x_pt,
            y_pt,
            width_pt,
            height_pt,
            angle_deg,
        });

        overlay_words.push(OverlayWord {
            text: trimmed.to_owned(),
            left_pct: (native_box[0] / coord_w * 100.0).clamp(0.0, 100.0),
            top_pct: (native_box[1] / coord_h * 100.0).clamp(0.0, 100.0),
            width_pct: (((native_box[2] - native_box[0]) / coord_w) * 100.0).clamp(0.1, 100.0),
            height_pct: (((native_box[3] - native_box[1]) / coord_h) * 100.0).clamp(0.1, 100.0),
        });
    }

    Ok((pdf_words, overlay_words, result.full_text))
}

// ============================================================================
// Image Format Encoders (PNG, JPEG, WebP)
// ============================================================================

fn encode_rgb_png(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>, DjvuConvertError> {
    let mut out = Vec::with_capacity((rgb.len() / 6).max(512));
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| DjvuConvertError::Encode(format!("png header failed: {err}")))?;
        writer
            .write_image_data(rgb)
            .map_err(|err| DjvuConvertError::Encode(format!("png write failed: {err}")))?;
    }
    Ok(out)
}

fn encode_rgb_jpeg(
    rgb: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> Result<Vec<u8>, DjvuConvertError> {
    let mut out = Vec::with_capacity((rgb.len() / 8).max(512));
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    encoder
        .encode(rgb, width, height, ExtendedColorType::Rgb8)
        .map_err(|err| DjvuConvertError::Encode(format!("jpeg encode failed: {err}")))?;
    Ok(out)
}

fn encode_rgb_webp(rgb: &[u8], width: u32, height: u32) -> Result<Vec<u8>, DjvuConvertError> {
    let mut out = Vec::with_capacity((rgb.len() / 6).max(512));
    let encoder = image_webp::WebPEncoder::new(&mut out);
    encoder
        .encode(rgb, width, height, image_webp::ColorType::Rgb8)
        .map_err(|err| DjvuConvertError::Encode(format!("webp encode failed: {err}")))?;
    Ok(out)
}

fn use_jpeg_for_archive(options: &DjvuConvertOptions) -> bool {
    options.jpeg_quality.is_some()
        || matches!(
            options.preset,
            DjvuPdfPreset::UltraSmall | DjvuPdfPreset::Balanced
        )
}

// ============================================================================
// Single-Page Processing Pipeline
// ============================================================================

struct PageProcessContext<'a> {
    options: &'a DjvuConvertOptions,
    preset: ResolvedPreset,
    total_source_pages: usize,
    source_to_out: &'a BTreeMap<usize, usize>,
    ocr_engine: Option<&'a dyn OcrEngine>,
}

/// Decodes one DjVu page into MRC layers, falling back cleanly to a permissive flat raster if
/// strict layer extraction fails.
fn decode_page_layers_or_fallback(
    page: &DjVuPage,
    page_index: usize,
) -> Result<(DecodedMrcLayers, bool), DjvuConvertError> {
    if page.width() == 0 || page.height() == 0 {
        return Err(DjvuConvertError::Decode(format!(
            "DjVu page {} has zero dimensions ({}x{})",
            page_index + 1,
            page.width(),
            page.height()
        )));
    }
    if let Ok(layers) = djvu_render::decode_mrc_layers(page, false) {
        return Ok((layers, false));
    }
    if let Ok(layers) = djvu_render::decode_mrc_layers(page, true) {
        return Ok((layers, false));
    }
    let raw_w = u32::from(page.width());
    let raw_h = u32::from(page.height());
    let pm = djvu_render::render_pixmap(
        page,
        &RenderOptions {
            width: raw_w,
            height: raw_h,
            permissive: true,
            ..Default::default()
        },
    )
    .map_err(|err| DjvuConvertError::Decode(err.to_string()))?;
    let rgb = pm.to_rgb();
    let layers = DecodedMrcLayers {
        width: pm.width,
        height: pm.height,
        dpi: page.dpi(),
        mask: None,
        bg_rgb: Some((pm.width, pm.height, rgb)),
        fg: DecodedForeground::UniformRgb([0, 0, 0]),
    };
    Ok((layers, true))
}

fn build_mrc_page_content(
    layers: &DecodedMrcLayers,
    native_dpi: u32,
    options: &DjvuConvertOptions,
    preset: ResolvedPreset,
) -> Result<(MrcPageContent, bool), DjvuConvertError> {
    let disp_w = layers.width.max(1);
    let disp_h = layers.height.max(1);

    let target_mask_dpi = match options.dpi {
        DpiTarget::Fixed(d) => Some(d),
        DpiTarget::Native => preset.mask_max_dpi,
    };
    let target_bg_dpi = match (options.dpi, preset.bg_max_dpi) {
        (DpiTarget::Fixed(d), Some(cap)) => Some(d.min(cap)),
        (DpiTarget::Fixed(d), None) => Some(d),
        (DpiTarget::Native, cap) => cap,
    };

    let converted_mask = if let Some(raw_mask) = &layers.mask {
        let mut bm = BilevelBitmap::try_new(raw_mask.width, raw_mask.height, raw_mask.data.clone())
            .map_err(|err| DjvuConvertError::Decode(err.to_string()))?;
        if let Some(max_dpi) = target_mask_dpi
            && (matches!(options.dpi, DpiTarget::Fixed(_)) || native_dpi > max_dpi)
            && max_dpi != native_dpi
        {
            let dst_w = ((f64::from(disp_w) * f64::from(max_dpi)) / f64::from(native_dpi))
                .round()
                .max(1.0) as u32;
            let dst_h = ((f64::from(disp_h) * f64::from(max_dpi)) / f64::from(native_dpi))
                .round()
                .max(1.0) as u32;
            bm = scale_bilevel_bitmap(&bm, dst_w, dst_h)?;
        }
        Some(bm)
    } else {
        None
    };

    let scale_color_layer =
        |w: u32, h: u32, rgb: &[u8], cap_dpi: Option<u32>| -> (u32, u32, Vec<u8>) {
            let Some(max_dpi) = cap_dpi else {
                return (w, h, rgb.to_vec());
            };
            let eff_dpi = f64::from(native_dpi) * f64::from(w) / f64::from(disp_w);
            if eff_dpi > f64::from(max_dpi) + 0.5 {
                let dst_w = ((f64::from(disp_w) * f64::from(max_dpi)) / f64::from(native_dpi))
                    .round()
                    .clamp(1.0, f64::from(w)) as u32;
                let dst_h = ((f64::from(disp_h) * f64::from(max_dpi)) / f64::from(native_dpi))
                    .round()
                    .clamp(1.0, f64::from(h)) as u32;
                (dst_w, dst_h, scale_rgb_image(rgb, w, h, dst_w, dst_h))
            } else {
                (w, h, rgb.to_vec())
            }
        };

    match (converted_mask, &layers.bg_rgb, &layers.fg) {
        (Some(mask), None, DecodedForeground::UniformRgb(ink_rgb)) => Ok((
            MrcPageContent::Bilevel {
                mask,
                ink_rgb: *ink_rgb,
            },
            true,
        )),
        (Some(mask), bg_opt, fg_layer) => {
            let (bg_width, bg_height, bg_rgb) = match bg_opt {
                Some((bw, bh, rgb)) => scale_color_layer(*bw, *bh, rgb, target_bg_dpi),
                None => (1, 1, vec![255, 255, 255]),
            };
            let fg = match fg_layer {
                DecodedForeground::UniformRgb(rgb) => MrcForeground::UniformRgb(*rgb),
                DecodedForeground::ImageRgb { width, height, rgb } => {
                    let (fw, fh, frgb) = scale_color_layer(*width, *height, rgb, target_bg_dpi);
                    MrcForeground::ImageRgb {
                        width: fw,
                        height: fh,
                        rgb: frgb,
                    }
                }
            };
            Ok((
                MrcPageContent::Compound {
                    mask,
                    bg_width,
                    bg_height,
                    bg_rgb,
                    fg,
                },
                true,
            ))
        }
        (None, Some((bw, bh, rgb)), _) => {
            let (cw, ch, crgb) = scale_color_layer(*bw, *bh, rgb, target_bg_dpi);
            Ok((
                MrcPageContent::ContinuousTone {
                    width: cw,
                    height: ch,
                    rgb: crgb,
                },
                false,
            ))
        }
        (None, None, _) => Ok((
            MrcPageContent::ContinuousTone {
                width: 1,
                height: 1,
                rgb: vec![255, 255, 255],
            },
            false,
        )),
    }
}

fn process_single_page(
    page: &DjVuPage,
    src_page_idx: usize,
    ctx: &PageProcessContext<'_>,
) -> Result<ProcessedPage, DjvuConvertError> {
    if page.width() == 0 || page.height() == 0 {
        return Err(DjvuConvertError::Decode(format!(
            "DjVu page {} has zero dimensions ({}x{})",
            src_page_idx + 1,
            page.width(),
            page.height()
        )));
    }
    let options = ctx.options;
    let native_dpi = page_native_dpi(page);
    let (disp_w, disp_h) = page_display_size(page);
    let page_width_pt = (disp_w as f32) * 72.0 / (native_dpi as f32);
    let page_height_pt = (disp_h as f32) * 72.0 / (native_dpi as f32);

    // Extract embedded text layer first so we know whether MissingTextOnly needs OCR.
    let (embedded_pdf_words, embedded_overlay_words, embedded_plain) =
        extract_djvu_text_words(page, disp_w, disp_h, native_dpi);
    let has_embedded_text = !embedded_plain.trim().is_empty();

    let run_ocr = match options.ocr_mode {
        DjvuOcrMode::Off => false,
        DjvuOcrMode::MissingTextOnly => !has_embedded_text,
        DjvuOcrMode::ForceAll => true,
    };

    let needs_visual = match options.format {
        DjvuOutputFormat::Text | DjvuOutputFormat::Markdown => run_ocr,
        DjvuOutputFormat::Epub if options.epub_layout == EpubLayout::Reflowable => {
            run_ocr || !(options.preserve_text && has_embedded_text)
        }
        _ => true,
    };

    let decoded_layers = if needs_visual {
        Some(decode_page_layers_or_fallback(page, src_page_idx)?.0)
    } else {
        None
    };

    // Execute OCR on a separate temporary RGB bitmap so MRC layers are never mutated.
    let (pdf_words, overlay_words, plain_text, ocred) = if run_ocr {
        let engine = ctx.ocr_engine.ok_or_else(|| {
            DjvuConvertError::Ocr("ocr requested but no ocr engine was initialized".to_owned())
        })?;
        let layers = decoded_layers.as_ref().ok_or_else(|| {
            DjvuConvertError::Decode("missing decoded page layers for ocr".to_owned())
        })?;
        let ocr_dpi = native_dpi.min(MAX_OCR_DPI);
        let (ocr_w, ocr_h, _) = compute_target_dimensions(
            layers.width,
            layers.height,
            native_dpi,
            DpiTarget::Fixed(ocr_dpi),
        );
        let ocr_rgb = composite_mrc_layers_to_rgb(layers, ocr_w, ocr_h);
        let (words, overlays, full_text) = run_page_ocr(
            engine,
            PageOcrRequest {
                page_index: src_page_idx,
                rgb: ocr_rgb,
                img_w: ocr_w,
                img_h: ocr_h,
                page_width_pt,
                page_height_pt,
                ocr_dpi,
                languages: &options.ocr_languages,
            },
        )?;
        (words, overlays, full_text, true)
    } else if options.preserve_text {
        (
            embedded_pdf_words,
            embedded_overlay_words,
            embedded_plain,
            false,
        )
    } else {
        (Vec::new(), Vec::new(), String::new(), false)
    };

    let (pdf_links, overlay_links) = if options.preserve_links
        && matches!(
            options.format,
            DjvuOutputFormat::Pdf | DjvuOutputFormat::Epub
        ) {
        extract_djvu_links(
            page,
            disp_w,
            disp_h,
            native_dpi,
            ctx.total_source_pages,
            ctx.source_to_out,
        )
    } else {
        (Vec::new(), Vec::new())
    };

    let (out_width, out_height, out_dpi) =
        compute_target_dimensions(disp_w, disp_h, native_dpi, options.dpi);

    match options.format {
        DjvuOutputFormat::Pdf => {
            let layers = decoded_layers.as_ref().ok_or_else(|| {
                DjvuConvertError::Decode("missing decoded page layers for pdf".to_owned())
            })?;
            let (content, is_mrc) =
                build_mrc_page_content(layers, native_dpi, options, ctx.preset)?;
            let spec = MrcPageSpec {
                width_pt: page_width_pt,
                height_pt: page_height_pt,
                content,
                words: pdf_words,
                links: pdf_links,
            };
            Ok(ProcessedPage {
                pdf_spec: Some(spec),
                raster: None,
                encoded_image: None,
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc,
            })
        }
        DjvuOutputFormat::Tiff => {
            let layers = decoded_layers.as_ref().ok_or_else(|| {
                DjvuConvertError::Decode("missing decoded page layers for tiff".to_owned())
            })?;
            let is_pure_bilevel = layers.mask.is_some()
                && layers.bg_rgb.is_none()
                && matches!(layers.fg, DecodedForeground::UniformRgb([0, 0, 0]));
            let raster = if is_pure_bilevel {
                let raw_mask = layers
                    .mask
                    .as_ref()
                    .ok_or_else(|| DjvuConvertError::Decode("missing bilevel mask".to_owned()))?;
                let bm =
                    BilevelBitmap::try_new(raw_mask.width, raw_mask.height, raw_mask.data.clone())
                        .map_err(|err| DjvuConvertError::Decode(err.to_string()))?;
                let scaled = scale_bilevel_bitmap(&bm, out_width, out_height)?;
                PreparedRaster::Bilevel(scaled)
            } else {
                let rgb = composite_mrc_layers_to_rgb(layers, out_width, out_height);
                PreparedRaster::Rgb8 {
                    width: out_width,
                    height: out_height,
                    rgb,
                }
            };
            Ok(ProcessedPage {
                pdf_spec: None,
                raster: Some(raster),
                encoded_image: None,
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc: is_pure_bilevel,
            })
        }
        DjvuOutputFormat::Png => {
            let layers = decoded_layers.as_ref().ok_or_else(|| {
                DjvuConvertError::Decode("missing decoded page layers for png".to_owned())
            })?;
            let rgb = composite_mrc_layers_to_rgb(layers, out_width, out_height);
            let encoded = encode_rgb_png(&rgb, out_width, out_height)?;
            Ok(ProcessedPage {
                pdf_spec: None,
                raster: None,
                encoded_image: Some((encoded, "png", "image/png")),
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc: false,
            })
        }
        DjvuOutputFormat::Jpeg => {
            let layers = decoded_layers.as_ref().ok_or_else(|| {
                DjvuConvertError::Decode("missing decoded page layers for jpeg".to_owned())
            })?;
            let rgb = composite_mrc_layers_to_rgb(layers, out_width, out_height);
            let encoded = encode_rgb_jpeg(&rgb, out_width, out_height, ctx.preset.jpeg_quality)?;
            Ok(ProcessedPage {
                pdf_spec: None,
                raster: None,
                encoded_image: Some((encoded, "jpg", "image/jpeg")),
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc: false,
            })
        }
        DjvuOutputFormat::Webp => {
            let layers = decoded_layers.as_ref().ok_or_else(|| {
                DjvuConvertError::Decode("missing decoded page layers for webp".to_owned())
            })?;
            let rgb = composite_mrc_layers_to_rgb(layers, out_width, out_height);
            let encoded = encode_rgb_webp(&rgb, out_width, out_height)?;
            Ok(ProcessedPage {
                pdf_spec: None,
                raster: None,
                encoded_image: Some((encoded, "webp", "image/webp")),
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc: false,
            })
        }
        DjvuOutputFormat::Cbz | DjvuOutputFormat::Epub => {
            let need_image = options.format == DjvuOutputFormat::Cbz
                || options.epub_layout == EpubLayout::Fixed
                || plain_text.trim().is_empty();
            let encoded_image = if need_image {
                let layers = decoded_layers.as_ref().ok_or_else(|| {
                    DjvuConvertError::Decode("missing decoded page layers for archive".to_owned())
                })?;
                let rgb = composite_mrc_layers_to_rgb(layers, out_width, out_height);
                if use_jpeg_for_archive(options) {
                    let bytes =
                        encode_rgb_jpeg(&rgb, out_width, out_height, ctx.preset.jpeg_quality)?;
                    Some((bytes, "jpg", "image/jpeg"))
                } else {
                    let bytes = encode_rgb_png(&rgb, out_width, out_height)?;
                    Some((bytes, "png", "image/png"))
                }
            } else {
                None
            };
            Ok(ProcessedPage {
                pdf_spec: None,
                raster: None,
                encoded_image,
                out_width,
                out_height,
                out_dpi,
                plain_text,
                overlay_words,
                overlay_links,
                ocred,
                is_mrc: false,
            })
        }
        DjvuOutputFormat::Text | DjvuOutputFormat::Markdown => Ok(ProcessedPage {
            pdf_spec: None,
            raster: None,
            encoded_image: None,
            out_width,
            out_height,
            out_dpi,
            plain_text,
            overlay_words,
            overlay_links,
            ocred,
            is_mrc: false,
        }),
    }
}

// ============================================================================
// Output Container Writers (EPUB 3, CBZ, TIFF, Text, Markdown)
// ============================================================================

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() && !matches!(c, '\n' | '\r' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

fn write_epub_nav_nodes(
    out: &mut String,
    nodes: &[MrcOutlineNode],
    page_prefix: &str,
    depth: usize,
) {
    let indent = "  ".repeat(depth);
    for node in nodes {
        let target_page = node.page_index.unwrap_or(0) + 1;
        let title = xml_escape(&node.title);
        let _ = write!(
            out,
            "{indent}<li><a href=\"{page_prefix}-{target_page:04}.xhtml\">{title}</a>"
        );
        if !node.children.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "{indent}  <ol>");
            write_epub_nav_nodes(out, &node.children, page_prefix, depth + 2);
            let _ = write!(out, "{indent}  </ol>\n{indent}");
        }
        out.push_str("</li>\n");
    }
}

fn build_epub_nav_xhtml(
    outlines: &[MrcOutlineNode],
    page_count: usize,
    page_prefix: &str,
) -> String {
    let mut items = String::new();
    if outlines.is_empty() {
        for idx in 1..=page_count {
            let _ = writeln!(
                items,
                "      <li><a href=\"{page_prefix}-{idx:04}.xhtml\">Page {idx}</a></li>"
            );
        }
    } else {
        write_epub_nav_nodes(&mut items, outlines, page_prefix, 3);
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE html>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n\
         <head><meta charset=\"UTF-8\"/><title>Contents</title></head>\n\
         <body>\n\
           <nav epub:type=\"toc\" id=\"toc\">\n\
             <h1>Contents</h1>\n\
             <ol>\n\
         {items}\
             </ol>\n\
           </nav>\n\
         </body>\n\
         </html>\n"
    )
}

fn build_fixed_epub_page_xhtml(
    page_num: usize,
    img_filename: &str,
    width: u32,
    height: u32,
    words: &[OverlayWord],
    links: &[OverlayLink],
) -> String {
    let mut html = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE html>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n\
         <head>\n\
           <meta charset=\"UTF-8\"/>\n\
           <meta name=\"viewport\" content=\"width={width}, height={height}\"/>\n\
           <title>Page {page_num}</title>\n\
           <style>\n\
             html, body {{ margin: 0; padding: 0; width: {width}px; height: {height}px; overflow: hidden; }}\n\
             .page {{ position: relative; width: {width}px; height: {height}px; }}\n\
             .page img {{ display: block; width: {width}px; height: {height}px; }}\n\
             .ocr-word {{ position: absolute; color: transparent; white-space: pre; line-height: 1; }}\n\
             .djvu-link {{ position: absolute; display: block; text-decoration: none; }}\n\
           </style>\n\
         </head>\n\
         <body>\n\
           <div class=\"page\">\n\
             <img src=\"../images/{img_filename}\" alt=\"Page {page_num}\" width=\"{width}\" height=\"{height}\"/>\n"
    );

    for word in words {
        let escaped = xml_escape(&word.text);
        let _ = writeln!(
            html,
            "    <span class=\"ocr-word\" style=\"left:{:.3}%;top:{:.3}%;width:{:.3}%;height:{:.3}%;\">{escaped}</span>",
            word.left_pct, word.top_pct, word.width_pct, word.height_pct
        );
    }

    for link in links {
        let href = xml_escape(&link.href);
        let _ = writeln!(
            html,
            "    <a class=\"djvu-link\" href=\"{href}\" style=\"left:{:.3}%;top:{:.3}%;width:{:.3}%;height:{:.3}%;\"> </a>",
            link.left_pct, link.top_pct, link.width_pct, link.height_pct
        );
    }

    html.push_str("  </div>\n</body>\n</html>\n");
    html
}

fn build_reflowable_epub_chapter_xhtml(
    page_num: usize,
    plain_text: &str,
    fallback_image: Option<(&str, u32, u32)>,
) -> String {
    let mut body = String::new();
    let trimmed = plain_text.trim();
    if !trimmed.is_empty() {
        for para in trimmed.split("\n\n") {
            let clean = para.trim();
            if clean.is_empty() {
                continue;
            }
            let escaped = xml_escape(clean).replace('\n', "<br/>");
            let _ = writeln!(body, "    <p>{escaped}</p>");
        }
    } else if let Some((img_filename, width, height)) = fallback_image {
        let _ = writeln!(
            body,
            "    <figure class=\"page-scan\"><img src=\"images/{img_filename}\" alt=\"Page {page_num}\" width=\"{width}\" height=\"{height}\"/></figure>"
        );
    } else {
        let _ = writeln!(body, "    <p> </p>");
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE html>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n\
         <head>\n\
           <meta charset=\"UTF-8\"/>\n\
           <title>Page {page_num}</title>\n\
           <link rel=\"stylesheet\" type=\"text/css\" href=\"style.css\"/>\n\
         </head>\n\
         <body>\n\
           <section id=\"page-{page_num}\">\n\
             <h2>Page {page_num}</h2>\n\
         {body}\
           </section>\n\
         </body>\n\
         </html>\n"
    )
}

fn build_epub_bytes(
    pages: &[ProcessedPage],
    outlines: &[MrcOutlineNode],
    metadata: &MrcDocMetadata,
    layout: EpubLayout,
) -> Result<Vec<u8>, DjvuConvertError> {
    let mut cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(&mut cursor);

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    // 1. mimetype MUST be the first entry and stored uncompressed (EPUB 3 specification).
    zip.start_file("mimetype", stored)
        .map_err(|err| DjvuConvertError::Encode(format!("epub mimetype failed: {err}")))?;
    zip.write_all(b"application/epub+zip")?;

    // 2. META-INF/container.xml
    const CONTAINER_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n\
  <rootfiles>\n\
    <rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/>\n\
  </rootfiles>\n\
</container>\n";
    zip.start_file("META-INF/container.xml", deflated)
        .map_err(|err| DjvuConvertError::Encode(format!("epub container failed: {err}")))?;
    zip.write_all(CONTAINER_XML.as_bytes())?;

    let mut manifest = String::from(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
    );
    let mut spine = String::new();

    match layout {
        EpubLayout::Fixed => {
            for (idx, page) in pages.iter().enumerate() {
                let page_num = idx + 1;
                let (img_bytes, ext, mime) = page.encoded_image.as_ref().ok_or_else(|| {
                    DjvuConvertError::Encode(format!(
                        "missing image payload for epub page {page_num}"
                    ))
                })?;
                let img_name = format!("page-{page_num:04}.{ext}");
                let img_zip_path = format!("OEBPS/images/{img_name}");
                zip.start_file(&img_zip_path, stored).map_err(|err| {
                    DjvuConvertError::Encode(format!("epub image entry failed: {err}"))
                })?;
                zip.write_all(img_bytes)?;

                let xhtml = build_fixed_epub_page_xhtml(
                    page_num,
                    &img_name,
                    page.out_width,
                    page.out_height,
                    &page.overlay_words,
                    &page.overlay_links,
                );
                let xhtml_href = format!("pages/page-{page_num:04}.xhtml");
                let xhtml_zip_path = format!("OEBPS/{xhtml_href}");
                zip.start_file(&xhtml_zip_path, deflated).map_err(|err| {
                    DjvuConvertError::Encode(format!("epub xhtml entry failed: {err}"))
                })?;
                zip.write_all(xhtml.as_bytes())?;

                let _ = writeln!(
                    manifest,
                    "    <item id=\"img-{page_num:04}\" href=\"images/{img_name}\" media-type=\"{mime}\"/>"
                );
                let _ = writeln!(
                    manifest,
                    "    <item id=\"page-{page_num:04}\" href=\"{xhtml_href}\" media-type=\"application/xhtml+xml\"/>"
                );
                let _ = writeln!(spine, "    <itemref idref=\"page-{page_num:04}\"/>");
            }
        }
        EpubLayout::Reflowable => {
            const STYLE_CSS: &str = "body { font-family: serif; line-height: 1.5; margin: 1.2em; }\n\
h2 { font-size: 1.15em; margin-top: 1.4em; }\n\
p { margin: 0.6em 0; }\n\
figure.page-scan { margin: 1em 0; text-align: center; }\n\
figure.page-scan img { max-width: 100%; height: auto; }\n";
            zip.start_file("OEBPS/style.css", deflated)
                .map_err(|err| DjvuConvertError::Encode(format!("epub css entry failed: {err}")))?;
            zip.write_all(STYLE_CSS.as_bytes())?;
            manifest
                .push_str("    <item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>\n");

            for (idx, page) in pages.iter().enumerate() {
                let page_num = idx + 1;
                let fallback_img = if page.plain_text.trim().is_empty() {
                    if let Some((img_bytes, ext, mime)) = page.encoded_image.as_ref() {
                        let img_name = format!("page-{page_num:04}.{ext}");
                        let img_zip_path = format!("OEBPS/images/{img_name}");
                        zip.start_file(&img_zip_path, stored).map_err(|err| {
                            DjvuConvertError::Encode(format!("epub fallback image failed: {err}"))
                        })?;
                        zip.write_all(img_bytes)?;
                        let _ = writeln!(
                            manifest,
                            "    <item id=\"img-{page_num:04}\" href=\"images/{img_name}\" media-type=\"{mime}\"/>"
                        );
                        Some((img_name, page.out_width, page.out_height))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let xhtml = build_reflowable_epub_chapter_xhtml(
                    page_num,
                    &page.plain_text,
                    fallback_img
                        .as_ref()
                        .map(|(name, w, h)| (name.as_str(), *w, *h)),
                );
                let chapter_href = format!("chapter-{page_num:04}.xhtml");
                let chapter_zip_path = format!("OEBPS/{chapter_href}");
                zip.start_file(&chapter_zip_path, deflated).map_err(|err| {
                    DjvuConvertError::Encode(format!("epub chapter entry failed: {err}"))
                })?;
                zip.write_all(xhtml.as_bytes())?;

                let _ = writeln!(
                    manifest,
                    "    <item id=\"chap-{page_num:04}\" href=\"{chapter_href}\" media-type=\"application/xhtml+xml\"/>"
                );
                let _ = writeln!(spine, "    <itemref idref=\"chap-{page_num:04}\"/>");
            }
        }
    }

    let nav_prefix = match layout {
        EpubLayout::Fixed => "pages/page",
        EpubLayout::Reflowable => "chapter",
    };
    let nav_xhtml = build_epub_nav_xhtml(outlines, pages.len(), nav_prefix);
    zip.start_file("OEBPS/nav.xhtml", deflated)
        .map_err(|err| DjvuConvertError::Encode(format!("epub nav entry failed: {err}")))?;
    zip.write_all(nav_xhtml.as_bytes())?;

    let title = xml_escape(metadata.title.as_deref().unwrap_or("DjVu Document"));
    let author = xml_escape(metadata.author.as_deref().unwrap_or(""));
    let rendition_meta = match layout {
        EpubLayout::Fixed => {
            "    <meta property=\"rendition:layout\">pre-paginated</meta>\n\
                 <meta property=\"rendition:spread\">auto</meta>\n"
        }
        EpubLayout::Reflowable => "    <meta property=\"rendition:layout\">reflowable</meta>\n",
    };
    let creator_line = if author.is_empty() {
        String::new()
    } else {
        format!("    <dc:creator>{author}</dc:creator>\n")
    };

    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\" prefix=\"rendition: http://www.idpf.org/vocab/rendition/#\">\n\
           <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
             <dc:identifier id=\"uid\">urn:ecclesiapdf:djvu-export</dc:identifier>\n\
             <dc:title>{title}</dc:title>\n\
         {creator_line}\
             <dc:language>en</dc:language>\n\
             <meta property=\"dcterms:modified\">2025-01-01T00:00:00Z</meta>\n\
         {rendition_meta}\
           </metadata>\n\
           <manifest>\n\
         {manifest}\
           </manifest>\n\
           <spine>\n\
         {spine}\
           </spine>\n\
         </package>\n"
    );

    zip.start_file("OEBPS/content.opf", deflated)
        .map_err(|err| DjvuConvertError::Encode(format!("epub opf entry failed: {err}")))?;
    zip.write_all(opf.as_bytes())?;

    zip.finish()
        .map_err(|err| DjvuConvertError::Encode(format!("epub zip finish failed: {err}")))?;
    Ok(cursor.into_inner())
}

fn build_cbz_bytes(
    pages: &[ProcessedPage],
    metadata: &MrcDocMetadata,
) -> Result<Vec<u8>, DjvuConvertError> {
    let mut cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(&mut cursor);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for (idx, page) in pages.iter().enumerate() {
        let page_num = idx + 1;
        let (img_bytes, ext, _) = page.encoded_image.as_ref().ok_or_else(|| {
            DjvuConvertError::Encode(format!("missing image payload for cbz page {page_num}"))
        })?;
        let name = format!("page-{page_num:04}.{ext}");
        zip.start_file(&name, stored)
            .map_err(|err| DjvuConvertError::Encode(format!("cbz image entry failed: {err}")))?;
        zip.write_all(img_bytes)?;
    }

    let mut comic_info = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ComicInfo>\n");
    if let Some(title) = metadata.title.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(comic_info, "  <Title>{}</Title>", xml_escape(title));
    }
    if let Some(author) = metadata.author.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(comic_info, "  <Writer>{}</Writer>", xml_escape(author));
    }
    if let Some(subject) = metadata.subject.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(comic_info, "  <Summary>{}</Summary>", xml_escape(subject));
    }
    if let Some(keywords) = metadata.keywords.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(comic_info, "  <Tags>{}</Tags>", xml_escape(keywords));
    }
    let _ = writeln!(comic_info, "  <PageCount>{}</PageCount>", pages.len());
    comic_info.push_str("</ComicInfo>\n");

    zip.start_file("ComicInfo.xml", deflated)
        .map_err(|err| DjvuConvertError::Encode(format!("cbz ComicInfo.xml failed: {err}")))?;
    zip.write_all(comic_info.as_bytes())?;

    zip.finish()
        .map_err(|err| DjvuConvertError::Encode(format!("cbz zip finish failed: {err}")))?;
    Ok(cursor.into_inner())
}

fn build_tiff_bytes(pages: &[ProcessedPage]) -> Result<Vec<u8>, DjvuConvertError> {
    let mut inputs = Vec::with_capacity(pages.len());
    for (idx, page) in pages.iter().enumerate() {
        let raster = page.raster.as_ref().ok_or_else(|| {
            DjvuConvertError::Encode(format!("missing raster payload for tiff page {}", idx + 1))
        })?;
        let data = match raster {
            PreparedRaster::Bilevel(bmp) => TiffPageData::Bilevel(bmp),
            PreparedRaster::Rgb8 { width, height, rgb } => TiffPageData::Rgb8 {
                width: *width,
                height: *height,
                pixels: rgb,
            },
        };
        inputs.push(TiffPageInput {
            data,
            dpi_x: page.out_dpi,
            dpi_y: page.out_dpi,
        });
    }
    write_multipage_tiff(&inputs).map_err(|err| DjvuConvertError::Encode(err.to_string()))
}

fn build_plain_text(pages: &[ProcessedPage]) -> String {
    let mut out = String::new();
    for (idx, page) in pages.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        let _ = writeln!(out, "--- Page {} ---", idx + 1);
        let body = page.plain_text.trim();
        if !body.is_empty() {
            out.push_str(body);
        }
    }
    out.push('\n');
    out
}

fn write_markdown_outline_nodes(out: &mut String, nodes: &[MrcOutlineNode], depth: usize) {
    let indent = "  ".repeat(depth);
    for node in nodes {
        let page_num = node.page_index.unwrap_or(0) + 1;
        let _ = writeln!(out, "{indent}- [{}](#page-{page_num})", node.title.trim());
        if !node.children.is_empty() {
            write_markdown_outline_nodes(out, &node.children, depth + 1);
        }
    }
}

fn build_markdown_text(
    pages: &[ProcessedPage],
    outlines: &[MrcOutlineNode],
    metadata: &MrcDocMetadata,
) -> String {
    let title = metadata.title.as_deref().unwrap_or("DjVu Document");
    let mut out = format!("# {title}\n\n");
    if let Some(author) = metadata.author.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "*Author:* {author}\n");
    }
    if !outlines.is_empty() {
        out.push_str("## Contents\n\n");
        write_markdown_outline_nodes(&mut out, outlines, 0);
        out.push('\n');
    }
    for (idx, page) in pages.iter().enumerate() {
        let page_num = idx + 1;
        let _ = writeln!(out, "## Page {page_num}\n");
        let body = page.plain_text.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }
    out
}

// ============================================================================
// Public Conversion Entry Points
// ============================================================================

/// Converts a single DjVu file (single-page, bundled, or indirect multi-file) to `output`.
///
/// For directory-based image formats ([`DjvuOutputFormat::Png`], [`DjvuOutputFormat::Jpeg`],
/// [`DjvuOutputFormat::Webp`]), `output` is created as a directory containing `page-0001.<ext>`,
/// `page-0002.<ext>`, and so on. All other formats write atomically via a unique sibling `.tmp`
/// file so interrupted or cancelled conversions never leave partial output behind.
///
/// # Errors
///
/// Returns:
/// - [`DjvuConvertError::InvalidOption`] for out-of-range DPI, JPEG quality, or page indices,
/// - [`DjvuConvertError::PathTraversal`] if `input`, `output`, or an indirect `DIRM` component
///   escapes `options.allowed_root` or uses traversal segments,
/// - [`DjvuConvertError::Decode`] if the DjVu container or page layers are malformed,
/// - [`DjvuConvertError::Ocr`] if OCR is enabled and fails,
/// - [`DjvuConvertError::Pdf`] or [`DjvuConvertError::Encode`] if serialization fails,
/// - [`DjvuConvertError::Cancelled`] if `cancel` is triggered,
/// - [`DjvuConvertError::Io`] on filesystem I/O failures.
pub fn convert_djvu_file(
    input: &Path,
    output: &Path,
    options: &DjvuConvertOptions,
    progress: Option<&(dyn Fn(DjvuConvertProgress) + Send + Sync)>,
    cancel: Option<&AtomicBool>,
) -> Result<DjvuConvertReport, DjvuConvertError> {
    let started = Instant::now();
    check_cancelled(cancel)?;

    let preset = resolve_preset(options)?;

    // Validate confinement before touching any files.
    let canon_root = if let Some(root) = options.allowed_root.as_deref() {
        let canon = fs::canonicalize(root).map_err(|err| {
            DjvuConvertError::PathTraversal(format!(
                "cannot resolve allowed root '{}': {err}",
                root.display()
            ))
        })?;
        confine_output_path(output, &canon)?;
        Some(canon)
    } else {
        None
    };

    let loaded = load_djvu_document(input, canon_root.as_deref())?;
    let doc = &loaded.doc;
    let total_source_pages = doc.page_count();

    check_cancelled(cancel)?;

    // Resolve and validate selected page indices.
    let selected_pages: Vec<usize> = match &options.pages {
        Some(indices) => {
            if indices.is_empty() {
                return Err(DjvuConvertError::InvalidOption(
                    "page selection must not be empty".to_owned(),
                ));
            }
            for &idx in indices {
                if idx >= total_source_pages {
                    return Err(DjvuConvertError::InvalidOption(format!(
                        "page index {idx} out of range for {total_source_pages}-page document"
                    )));
                }
            }
            indices.clone()
        }
        None => (0..total_source_pages).collect(),
    };

    let total_selected = selected_pages.len();
    let mut source_to_out = BTreeMap::new();
    for (out_idx, &src_idx) in selected_pages.iter().enumerate() {
        source_to_out.entry(src_idx).or_insert(out_idx);
    }

    if let Some(cb) = progress {
        cb(DjvuConvertProgress {
            current_page: 0,
            total_pages: total_selected,
            stage: "decoding".to_owned(),
            bytes_written: 0,
        });
    }

    let ocr_engine: Option<Box<dyn OcrEngine>> = if options.ocr_mode != DjvuOcrMode::Off {
        Some(build_ocr_engine(options))
    } else {
        None
    };

    let ctx = PageProcessContext {
        options,
        preset,
        total_source_pages,
        source_to_out: &source_to_out,
        ocr_engine: ocr_engine.as_deref(),
    };

    let threads = options
        .threads
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(4)
        })
        .clamp(1, 16);
    let batch_size = (threads * 2).max(16);

    let completed_counter = AtomicUsize::new(0);
    let mut processed_pages: Vec<ProcessedPage> = Vec::with_capacity(total_selected);

    for chunk in selected_pages.chunks(batch_size) {
        check_cancelled(cancel)?;

        if threads == 1 || chunk.len() == 1 {
            for &src_idx in chunk {
                check_cancelled(cancel)?;
                let page = doc
                    .page(src_idx)
                    .map_err(|err| DjvuConvertError::Decode(err.to_string()))?;
                let processed = process_single_page(page, src_idx, &ctx)?;
                let done = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(cb) = progress {
                    cb(DjvuConvertProgress {
                        current_page: done,
                        total_pages: total_selected,
                        stage: "processing pages".to_owned(),
                        bytes_written: 0,
                    });
                }
                processed_pages.push(processed);
            }
        } else {
            let worker_count = threads.min(chunk.len());
            let next_slot = AtomicUsize::new(0);
            let slots: Vec<Mutex<Option<Result<ProcessedPage, DjvuConvertError>>>> =
                (0..chunk.len()).map(|_| Mutex::new(None)).collect();

            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(|| {
                        loop {
                            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                                break;
                            }
                            let slot_idx = next_slot.fetch_add(1, Ordering::Relaxed);
                            let Some(&src_idx) = chunk.get(slot_idx) else {
                                break;
                            };
                            let result = match doc.page(src_idx) {
                                Ok(page) => process_single_page(page, src_idx, &ctx),
                                Err(err) => Err(DjvuConvertError::Decode(err.to_string())),
                            };
                            if let Ok(mut guard) = slots[slot_idx].lock() {
                                *guard = Some(result);
                            }
                            let done = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Some(cb) = progress {
                                cb(DjvuConvertProgress {
                                    current_page: done,
                                    total_pages: total_selected,
                                    stage: "processing pages".to_owned(),
                                    bytes_written: 0,
                                });
                            }
                        }
                    });
                }
            });

            check_cancelled(cancel)?;

            for slot in slots {
                let maybe = slot.into_inner().map_err(|_| {
                    DjvuConvertError::Encode("worker slot lock poisoned".to_owned())
                })?;
                let page_res = maybe.ok_or(DjvuConvertError::Cancelled)?;
                processed_pages.push(page_res?);
            }
        }
    }

    check_cancelled(cancel)?;

    let pages_ocred = processed_pages.iter().filter(|p| p.ocred).count();
    let mrc_pages = processed_pages.iter().filter(|p| p.is_mrc).count();

    let outlines = if options.preserve_bookmarks {
        convert_bookmarks(doc.bookmarks(), total_source_pages, &source_to_out)
    } else {
        Vec::new()
    };
    let metadata = extract_metadata(doc, input);

    if let Some(cb) = progress {
        cb(DjvuConvertProgress {
            current_page: total_selected,
            total_pages: total_selected,
            stage: "writing output".to_owned(),
            bytes_written: 0,
        });
    }

    let output_bytes: u64 = match options.format {
        DjvuOutputFormat::Pdf => {
            let mut specs = Vec::with_capacity(processed_pages.len());
            for page in processed_pages {
                let spec = page.pdf_spec.ok_or_else(|| {
                    DjvuConvertError::Pdf("missing pdf page specification".to_owned())
                })?;
                specs.push(spec);
            }
            let pdf_opts = MrcPdfOptions {
                mask_codec: preset.mask_codec,
                jbig2_mode: preset.jbig2_mode,
                jpeg_quality: preset.jpeg_quality,
                lossless_color: preset.lossless_color,
                shared_jbig2_batch_size: 20,
            };
            let bytes = build_mrc_pdf(&specs, &outlines, &metadata, &pdf_opts)
                .map_err(|err| DjvuConvertError::Pdf(err.to_string()))?;
            write_file_atomic(output, &bytes, cancel)?;
            bytes.len() as u64
        }
        DjvuOutputFormat::Epub => {
            let bytes =
                build_epub_bytes(&processed_pages, &outlines, &metadata, options.epub_layout)?;
            write_file_atomic(output, &bytes, cancel)?;
            bytes.len() as u64
        }
        DjvuOutputFormat::Cbz => {
            let bytes = build_cbz_bytes(&processed_pages, &metadata)?;
            write_file_atomic(output, &bytes, cancel)?;
            bytes.len() as u64
        }
        DjvuOutputFormat::Tiff => {
            let bytes = build_tiff_bytes(&processed_pages)?;
            write_file_atomic(output, &bytes, cancel)?;
            bytes.len() as u64
        }
        DjvuOutputFormat::Png | DjvuOutputFormat::Jpeg | DjvuOutputFormat::Webp => {
            fs::create_dir_all(output)?;
            let mut total_written = 0u64;
            let ext = options.format.extension();
            for (idx, page) in processed_pages.iter().enumerate() {
                check_cancelled(cancel)?;
                let (bytes, _, _) = page.encoded_image.as_ref().ok_or_else(|| {
                    DjvuConvertError::Encode(format!(
                        "missing encoded image payload for page {}",
                        idx + 1
                    ))
                })?;
                let page_path = output.join(format!("page-{:04}.{ext}", idx + 1));
                write_file_atomic(&page_path, bytes, cancel)?;
                total_written = total_written.saturating_add(bytes.len() as u64);
            }
            total_written
        }
        DjvuOutputFormat::Text => {
            let text = build_plain_text(&processed_pages);
            let bytes = text.as_bytes();
            write_file_atomic(output, bytes, cancel)?;
            bytes.len() as u64
        }
        DjvuOutputFormat::Markdown => {
            let md = build_markdown_text(&processed_pages, &outlines, &metadata);
            let bytes = md.as_bytes();
            write_file_atomic(output, bytes, cancel)?;
            bytes.len() as u64
        }
    };

    if let Some(cb) = progress {
        cb(DjvuConvertProgress {
            current_page: total_selected,
            total_pages: total_selected,
            stage: "done".to_owned(),
            bytes_written: output_bytes,
        });
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(DjvuConvertReport {
        input: input.to_path_buf(),
        output: output.to_path_buf(),
        format: options.format,
        total_pages: total_source_pages,
        converted_pages: total_selected,
        pages_ocred,
        mrc_pages,
        input_bytes: loaded.total_input_bytes,
        output_bytes,
        elapsed_ms,
    })
}

/// Allocates a unique output path in `out_dir` for `input_path`, avoiding both in-batch stem
/// collisions and existing files on disk (`book (2).pdf`, `book (3).pdf`, ...).
fn allocate_batch_output_path(
    out_dir: &Path,
    input_path: &Path,
    format: DjvuOutputFormat,
    used_names: &mut HashSet<String>,
) -> PathBuf {
    let base_stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");

    let mut suffix = 1usize;
    loop {
        let candidate_name = if suffix == 1 {
            if format.is_directory_output() {
                base_stem.to_owned()
            } else {
                format!("{base_stem}.{}", format.extension())
            }
        } else if format.is_directory_output() {
            format!("{base_stem} ({suffix})")
        } else {
            format!("{base_stem} ({suffix}).{}", format.extension())
        };
        let candidate = out_dir.join(&candidate_name);
        let lower_key = candidate_name.to_ascii_lowercase();
        if !candidate.exists() && used_names.insert(lower_key) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Callback invoked with `(file_index, total_files, input_path, progress)` during
/// [`convert_djvu_batch`].
pub type DjvuBatchProgressCallback = dyn Fn(usize, usize, &Path, DjvuConvertProgress) + Send + Sync;

/// Batch-converts one or more DjVu files or directories into `out_dir`, continuing past per-file
/// errors and skipping indirect `FORM:DJVM` sibling component files.
///
/// # Errors
///
/// Returns [`DjvuConvertError::PathTraversal`] if any input, discovered entry, or `out_dir`
/// escapes `options.allowed_root`, [`DjvuConvertError::Io`] if input discovery or creating
/// `out_dir` fails, or [`DjvuConvertError::Cancelled`] if `cancel` is triggered. Per-file
/// conversion errors are recorded in [`DjvuBatchReport::outcomes`] instead of aborting the batch.
pub fn convert_djvu_batch(
    inputs: &[PathBuf],
    out_dir: &Path,
    recursive: bool,
    options: &DjvuConvertOptions,
    progress: Option<&DjvuBatchProgressCallback>,
    cancel: Option<&AtomicBool>,
) -> Result<DjvuBatchReport, DjvuConvertError> {
    check_cancelled(cancel)?;
    let _ = resolve_preset(options)?;

    let canon_root = if let Some(root) = options.allowed_root.as_deref() {
        let canon = fs::canonicalize(root).map_err(|err| {
            DjvuConvertError::PathTraversal(format!(
                "cannot resolve allowed root '{}': {err}",
                root.display()
            ))
        })?;
        confine_output_path(out_dir, &canon)?;
        for input in inputs {
            confine_existing_path(input, &canon)?;
        }
        Some(canon)
    } else {
        None
    };

    let discovered = discover_djvu_inputs_confined(inputs, recursive, canon_root.as_deref())?;
    fs::create_dir_all(out_dir)?;

    let total_files = discovered.len();
    let mut outcomes = Vec::with_capacity(total_files);
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut used_names = HashSet::new();

    for (file_idx, input_path) in discovered.into_iter().enumerate() {
        check_cancelled(cancel)?;

        let out_path =
            allocate_batch_output_path(out_dir, &input_path, options.format, &mut used_names);
        let file_cb = progress.map(|cb| {
            let p = input_path.clone();
            move |prog: DjvuConvertProgress| cb(file_idx, total_files, &p, prog)
        });
        let file_cb_ref: Option<&(dyn Fn(DjvuConvertProgress) + Send + Sync)> = file_cb
            .as_ref()
            .map(|f| f as &(dyn Fn(DjvuConvertProgress) + Send + Sync));

        match convert_djvu_file(&input_path, &out_path, options, file_cb_ref, cancel) {
            Ok(report) => {
                succeeded += 1;
                outcomes.push(DjvuBatchFileOutcome {
                    input: input_path,
                    output: Some(out_path),
                    report: Some(report),
                    error: None,
                });
            }
            Err(DjvuConvertError::Cancelled) => return Err(DjvuConvertError::Cancelled),
            Err(err) => {
                failed += 1;
                outcomes.push(DjvuBatchFileOutcome {
                    input: input_path,
                    output: None,
                    report: None,
                    error: Some(err.to_string()),
                });
            }
        }
    }

    Ok(DjvuBatchReport {
        outcomes,
        succeeded,
        failed,
    })
}

// ============================================================================
// Self-Contained Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use zip::ZipArchive;

    /// Minimal valid 279-byte bi-level DjVu (`192x256 @ 300 DPI`), containing a valid `Sjbz` chunk
    /// starting at offset 42 (`&SAMPLE_BILEVEL_DJVU[42..]`).
    const SAMPLE_BILEVEL_DJVU: &[u8] = &[
        0x41, 0x54, 0x26, 0x54, 0x46, 0x4f, 0x52, 0x4d, 0x00, 0x00, 0x01, 0x0b, 0x44, 0x4a, 0x56,
        0x55, 0x49, 0x4e, 0x46, 0x4f, 0x00, 0x00, 0x00, 0x0a, 0x00, 0xc0, 0x01, 0x00, 0x18, 0x00,
        0x2c, 0x01, 0x16, 0x01, 0x53, 0x6a, 0x62, 0x7a, 0x00, 0x00, 0x00, 0xed, 0x80, 0xbe, 0xd4,
        0x52, 0x02, 0x66, 0xe0, 0xa6, 0xfc, 0xbb, 0x1a, 0xf4, 0x41, 0x63, 0x9a, 0x98, 0x32, 0xcb,
        0xc0, 0xf0, 0x64, 0xc8, 0x58, 0x79, 0x6b, 0x24, 0x30, 0x08, 0x79, 0x99, 0x4b, 0x25, 0x59,
        0xda, 0x08, 0xcc, 0x97, 0x66, 0x1d, 0x81, 0xd9, 0x61, 0xa4, 0x27, 0xf9, 0x2b, 0xec, 0x93,
        0x09, 0xa5, 0x94, 0x9d, 0xa3, 0x4d, 0xad, 0xb4, 0x8f, 0xdc, 0xee, 0x8a, 0x0a, 0xb0, 0x6a,
        0xb5, 0xd7, 0xbe, 0x26, 0xdd, 0x30, 0x25, 0xc1, 0x66, 0x55, 0xaf, 0xaf, 0xc2, 0x6a, 0x28,
        0xae, 0xbd, 0xc4, 0x19, 0x92, 0xbe, 0x12, 0x86, 0x7c, 0x54, 0xd1, 0xaa, 0xf8, 0x73, 0x3c,
        0x16, 0x44, 0x63, 0x75, 0x98, 0x08, 0xeb, 0xed, 0x4a, 0xde, 0xf9, 0x4b, 0x15, 0xbd, 0x65,
        0x39, 0x6c, 0x22, 0xda, 0xe6, 0xc8, 0x7d, 0x94, 0xab, 0x6a, 0xa7, 0x1c, 0x16, 0xe9, 0xea,
        0xa8, 0x0c, 0x37, 0x65, 0xb8, 0xf3, 0x41, 0xc9, 0xfa, 0xa9, 0xcd, 0x5c, 0xe3, 0xd9, 0xb0,
        0xbf, 0x18, 0x45, 0x00, 0xe5, 0x9c, 0x9b, 0x70, 0x68, 0x47, 0x0a, 0xb1, 0xb9, 0x85, 0x4d,
        0xef, 0x57, 0xfe, 0x99, 0xbc, 0xcd, 0xda, 0x1c, 0x8a, 0xbe, 0x21, 0x7b, 0xb4, 0x65, 0xfc,
        0xed, 0x62, 0x56, 0x93, 0x2c, 0xa5, 0x82, 0x07, 0x99, 0xd9, 0x88, 0x6b, 0x81, 0x37, 0xa5,
        0x9c, 0x71, 0x12, 0xbc, 0xb4, 0xe2, 0xa8, 0x82, 0x8b, 0x15, 0x7d, 0x96, 0x42, 0x46, 0x1d,
        0x57, 0xc9, 0x09, 0x6b, 0x64, 0xa8, 0x17, 0x0a, 0x39, 0x01, 0xa2, 0x62, 0x6d, 0x6a, 0x7d,
        0x7b, 0x91, 0xa9, 0xc7, 0x13, 0xaf, 0x6e, 0x59, 0xb9, 0xb9, 0xdb, 0x73, 0xac, 0x2f, 0x7d,
        0xce, 0x0d, 0x29, 0x93, 0x5c, 0x31, 0x07, 0x8d, 0xdf,
    ];

    fn make_temp_dir(label: &str) -> PathBuf {
        let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ecclesia-djvu-convert-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    // ---- Test-only exact ZP + BZZ encoder for synthetic DIRM and NAVM fixtures ----

    struct TestZpEncoder {
        a: u32,
        low: u32,
        bits: Vec<u8>,
    }

    impl TestZpEncoder {
        fn new() -> Self {
            Self {
                a: 0,
                low: 0,
                bits: Vec::new(),
            }
        }

        fn add_low(&mut self, delta: u32) {
            self.low += delta;
            if self.low >= 0x10000 {
                self.low -= 0x10000;
                // Propagate carry into previously emitted bits.
                let mut i = self.bits.len();
                while i > 0 {
                    i -= 1;
                    if self.bits[i] == 0 {
                        self.bits[i] = 1;
                        return;
                    }
                    self.bits[i] = 0;
                }
            }
        }

        fn shift_out(&mut self, count: u32) {
            for _ in 0..count {
                let bit = ((self.low >> 15) & 1) as u8;
                self.bits.push(bit);
                self.low = (self.low << 1) & 0xffff;
            }
        }

        fn count_leading_ones_u16(mut x: u16) -> u32 {
            let mut n = 0u32;
            while (x & 0x8000) != 0 {
                n += 1;
                x <<= 1;
            }
            n
        }

        fn encode_passthrough(&mut self, bit: bool) {
            let z = 0x8000u32 + (self.a >> 1);
            if bit {
                // LPS / lower subinterval [a, z)
                let a_tmp = (self.a + (0x10000 - z)) as u16;
                let shift = Self::count_leading_ones_u16(a_tmp);
                self.shift_out(shift);
                self.a = ((u32::from(a_tmp)) << shift) & 0xffff;
            } else {
                // MPS / upper subinterval [z, 0x10000)
                self.add_low(z - self.a);
                self.shift_out(1);
                self.a = (z << 1) & 0xffff;
            }
        }

        fn encode_bit(&mut self, bit: bool, ctx: &mut u8) {
            use djvu_rs::zp::tables::{DN, M, P, UP};
            let st = usize::from(*ctx);
            let mps = (st & 1) != 0;
            let z = self.a + u32::from(P[st]);
            let boundary = 0x6000 + ((self.a + z) >> 2);
            let z_clamped = z.min(boundary);

            if bit == mps {
                if z <= 0x7fff {
                    self.add_low(z - self.a);
                    self.a = z;
                } else {
                    if self.a >= u32::from(M[st]) {
                        *ctx = UP[st];
                    }
                    self.add_low(z_clamped - self.a);
                    self.shift_out(1);
                    self.a = (z_clamped << 1) & 0xffff;
                }
            } else {
                let a_tmp = (self.a + (0x10000 - z_clamped)) as u16;
                *ctx = DN[st];
                let shift = Self::count_leading_ones_u16(a_tmp);
                self.shift_out(shift);
                self.a = ((u32::from(a_tmp)) << shift) & 0xffff;
            }
        }

        fn encode_raw_bits(&mut self, val: u32, bit_count: u32) {
            for shift in (0..bit_count).rev() {
                self.encode_passthrough(((val >> shift) & 1) != 0);
            }
        }

        fn encode_context_bits(
            &mut self,
            ctx: &mut [u8],
            ctx_base: usize,
            val: u32,
            bit_count: u32,
        ) {
            let subtree_offset = ctx_base - 1;
            let mut n = 1usize;
            for shift in (0..bit_count).rev() {
                let bit = ((val >> shift) & 1) != 0;
                self.encode_bit(bit, &mut ctx[subtree_offset + n]);
                n = (n << 1) | usize::from(bit);
            }
        }

        fn finish(mut self) -> Vec<u8> {
            // Pick midpoint of remaining interval [low, low + 0x10000 - a).
            let half = (0x10000 - self.a) >> 1;
            self.add_low(half.max(1));
            self.shift_out(16);
            while !self.bits.len().is_multiple_of(8) {
                self.bits.push(0);
            }
            let mut out = Vec::with_capacity(self.bits.len() / 8 + 2);
            for chunk in self.bits.as_chunks::<8>().0 {
                let mut byte = 0u8;
                for &b in chunk {
                    byte = (byte << 1) | b;
                }
                out.push(byte);
            }
            out.extend_from_slice(&[0x00, 0x00]);
            out
        }
    }

    /// Forward BWT + MTF + ZP encoder matching `djvu_rs::bzz_new::bzz_decode` for test fixtures.
    fn test_bzz_encode(input: &[u8]) -> Vec<u8> {
        let mut zp = TestZpEncoder::new();
        let mut ctx = [0u8; 300];

        if !input.is_empty() {
            // Build BWT block with sentinel marker (greater than any byte? No: in djvu bzz_new,
            // marker is sorted at position 0, i.e., strictly smaller than all byte values 0..=255!).
            // Notice inverse_bwt reverses the sequence by prepending at `remaining -= 1` starting
            // from follow=0: that means cyclic rotations of `input + [SENTINEL]` sorted with
            // SENTINEL < all bytes!
            let n = input.len() + 1;
            let mut rotations: Vec<usize> = (0..n).collect();
            let sym_at = |idx: usize| -> i16 {
                if idx == input.len() {
                    -1
                } else {
                    i16::from(input[idx])
                }
            };
            rotations.sort_by(|&a, &b| {
                for off in 0..n {
                    let sa = sym_at((a + off) % n);
                    let sb = sym_at((b + off) % n);
                    if sa != sb {
                        return sa.cmp(&sb);
                    }
                }
                std::cmp::Ordering::Equal
            });

            // Last column of sorted rotations (predecessor of each rotation start).
            let mut bwt_syms = Vec::with_capacity(n);
            for &start in &rotations {
                let prev = if start == 0 { n - 1 } else { start - 1 };
                bwt_syms.push(sym_at(prev));
            }

            zp.encode_raw_bits(n as u32, 24);
            // freq_shift = 0 (single passthrough 0 bit)
            zp.encode_passthrough(false);

            let mut mtf_order: [u8; 256] = std::array::from_fn(|i| i as u8);
            let mut freq_counts = [0u32; 4];
            let mut freq_add: u32 = 4;
            let mut last_mtf_pos: u32 = 3;

            for sym in bwt_syms {
                let mtf_pos: u32 = if sym < 0 {
                    256
                } else {
                    let b = sym as u8;
                    mtf_order
                        .iter()
                        .position(|&x| x == b)
                        .expect("byte always in mtf") as u32
                };

                let ctx_id = last_mtf_pos.min(2) as usize;
                let mut ctx_offset = 0usize;
                if mtf_pos == 0 {
                    zp.encode_bit(true, &mut ctx[ctx_offset + ctx_id]);
                } else {
                    zp.encode_bit(false, &mut ctx[ctx_offset + ctx_id]);
                    ctx_offset += 3;
                    if mtf_pos == 1 {
                        zp.encode_bit(true, &mut ctx[ctx_offset + ctx_id]);
                    } else {
                        zp.encode_bit(false, &mut ctx[ctx_offset + ctx_id]);
                        ctx_offset += 3;
                        let levels: [(u32, u32, u32, usize); 7] = [
                            (2, 3, 1, 2),
                            (4, 7, 2, 4),
                            (8, 15, 3, 8),
                            (16, 31, 4, 16),
                            (32, 63, 5, 32),
                            (64, 127, 6, 64),
                            (128, 255, 7, 128),
                        ];
                        let mut encoded = false;
                        for (lo, hi, bits, step) in levels {
                            if mtf_pos >= lo && mtf_pos <= hi {
                                zp.encode_bit(true, &mut ctx[ctx_offset]);
                                zp.encode_context_bits(
                                    &mut ctx,
                                    ctx_offset + 1,
                                    mtf_pos - lo,
                                    bits,
                                );
                                encoded = true;
                                break;
                            }
                            zp.encode_bit(false, &mut ctx[ctx_offset]);
                            ctx_offset += step;
                        }
                        let _ = encoded;
                    }
                }

                last_mtf_pos = mtf_pos;
                if sym >= 0 {
                    let b = sym as u8;
                    freq_add = freq_add.wrapping_add(freq_add);
                    if freq_add > 0x1000_0000 {
                        freq_add >>= 24;
                        for f in &mut freq_counts {
                            *f >>= 24;
                        }
                    }
                    let mut combined = freq_add;
                    if (mtf_pos as usize) < 4 {
                        combined = combined.saturating_add(freq_counts[mtf_pos as usize]);
                    }
                    let mut insert_at = mtf_pos as usize;
                    while insert_at >= 4 {
                        mtf_order[insert_at] = mtf_order[insert_at - 1];
                        insert_at -= 1;
                    }
                    while insert_at > 0 && combined >= freq_counts[insert_at - 1] {
                        mtf_order[insert_at] = mtf_order[insert_at - 1];
                        freq_counts[insert_at] = freq_counts[insert_at - 1];
                        insert_at -= 1;
                    }
                    mtf_order[insert_at] = b;
                    if insert_at < 4 {
                        freq_counts[insert_at] = combined;
                    }
                }
            }
        }

        // End-of-stream block size = 0
        zp.encode_raw_bits(0, 24);
        let bytes = zp.finish();
        // Self-check every synthetic BZZ payload decodes bit-identically.
        let decoded = djvu_rs::bzz_new::bzz_decode(&bytes).expect("test_bzz_encode must decode");
        assert_eq!(decoded, input, "test_bzz_encode roundtrip mismatch");
        bytes
    }

    fn push_iff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            out.push(0);
        }
    }

    fn build_info_chunk(width: u16, height: u16, dpi: u16) -> [u8; 10] {
        let mut info = [0u8; 10];
        info[0..2].copy_from_slice(&width.to_be_bytes());
        info[2..4].copy_from_slice(&height.to_be_bytes());
        info[4] = 24;
        info[5] = 0;
        info[6..8].copy_from_slice(&dpi.to_le_bytes());
        info[8] = 22;
        info[9] = 0;
        info
    }

    fn build_txta_chunk(words: &[(&str, u16, u16, u16, u16)]) -> Vec<u8> {
        let joined: String = words
            .iter()
            .map(|(w, _, _, _, _)| *w)
            .collect::<Vec<_>>()
            .join(" ");
        let text_bytes = joined.as_bytes();
        let mut out = Vec::new();
        let len = text_bytes.len();
        out.push(((len >> 16) & 0xff) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
        out.extend_from_slice(text_bytes);
        out.push(1); // version

        // Page zone (type = 1)
        out.push(1);
        let push_biased = |buf: &mut Vec<u8>, v: i32| {
            let raw = (v + 0x8000) as u16;
            buf.extend_from_slice(&raw.to_be_bytes());
        };
        let push_i24 = |buf: &mut Vec<u8>, v: usize| {
            buf.push(((v >> 16) & 0xff) as u8);
            buf.push(((v >> 8) & 0xff) as u8);
            buf.push((v & 0xff) as u8);
        };
        push_biased(&mut out, 0);
        push_biased(&mut out, 0);
        push_biased(&mut out, 192);
        push_biased(&mut out, 256);
        push_biased(&mut out, 0);
        push_i24(&mut out, len);
        push_i24(&mut out, words.len());

        let mut prev_x = 0i32;
        let mut prev_y = 0i32;
        let mut prev_w = 0i32;
        let mut prev_text_end = 0i32;
        let mut cursor = 0usize;

        for (i, &(word, x, y, w, h)) in words.iter().enumerate() {
            out.push(6); // Word zone
            let xi = i32::from(x);
            let yi = i32::from(y);
            let wi = i32::from(w);
            let hi = i32::from(h);
            let tstart = cursor as i32;
            if i == 0 {
                // First child delta relative to parent (0, 0, 192, 256)
                push_biased(&mut out, xi);
                push_biased(&mut out, 256 - (yi + hi));
                push_biased(&mut out, wi);
                push_biased(&mut out, hi);
                push_biased(&mut out, tstart);
            } else {
                // Sibling Word delta: x = dx + prev_x + prev_w, y = dy + prev_y
                push_biased(&mut out, xi - (prev_x + prev_w));
                push_biased(&mut out, yi - prev_y);
                push_biased(&mut out, wi);
                push_biased(&mut out, hi);
                push_biased(&mut out, tstart - prev_text_end);
            }
            push_i24(&mut out, word.len());
            push_i24(&mut out, 0);

            prev_x = xi;
            prev_y = yi;
            prev_w = wi;
            prev_text_end = tstart + (word.len() as i32);
            cursor += word.len() + 1;
        }
        out
    }

    fn build_navm_chunk(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for &(title, url) in entries {
            raw.push(0); // n_children = 0
            let tb = title.as_bytes();
            raw.push(((tb.len() >> 16) & 0xff) as u8);
            raw.push(((tb.len() >> 8) & 0xff) as u8);
            raw.push((tb.len() & 0xff) as u8);
            raw.extend_from_slice(tb);
            let ub = url.as_bytes();
            raw.push(((ub.len() >> 16) & 0xff) as u8);
            raw.push(((ub.len() >> 8) & 0xff) as u8);
            raw.push((ub.len() & 0xff) as u8);
            raw.extend_from_slice(ub);
        }
        test_bzz_encode(&raw)
    }

    fn build_dirm_chunk(names: &[&str], bundled: bool) -> Vec<u8> {
        let n = names.len();
        let mut meta = Vec::new();
        // sizes (3 bytes each)
        for _ in 0..n {
            meta.extend_from_slice(&[0u8, 0u8, 0u8]);
        }
        // flags (1 = Page)
        meta.extend(std::iter::repeat_n(1u8, n));
        // null-terminated IDs
        for name in names {
            meta.extend_from_slice(name.as_bytes());
            meta.push(0);
        }
        let bzz_meta = test_bzz_encode(&meta);

        let mut dirm = Vec::new();
        dirm.push(if bundled { 0x80 } else { 0x00 });
        dirm.extend_from_slice(&(n as u16).to_be_bytes());
        if bundled {
            for _ in 0..n {
                dirm.extend_from_slice(&0u32.to_be_bytes());
            }
        }
        dirm.extend_from_slice(&bzz_meta);
        dirm
    }

    fn build_single_page_djvu(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut form_body = Vec::new();
        form_body.extend_from_slice(b"DJVU");
        for &(id, payload) in chunks {
            push_iff_chunk(&mut form_body, id, payload);
        }
        let mut file = Vec::new();
        file.extend_from_slice(b"AT&T");
        file.extend_from_slice(b"FORM");
        file.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
        file.extend_from_slice(&form_body);
        file
    }

    fn build_bundled_djvm(
        pages: &[(&str, Vec<u8>)],
        bookmarks: &[(&str, &str)],
        meta_sexpr: Option<&[u8]>,
    ) -> Vec<u8> {
        let names: Vec<&str> = pages.iter().map(|(n, _)| *n).collect();
        let dirm = build_dirm_chunk(&names, true);

        let mut form_body = Vec::new();
        form_body.extend_from_slice(b"DJVM");
        push_iff_chunk(&mut form_body, b"DIRM", &dirm);
        if !bookmarks.is_empty() {
            let navm = build_navm_chunk(bookmarks);
            push_iff_chunk(&mut form_body, b"NAVM", &navm);
        }
        if let Some(meta) = meta_sexpr {
            push_iff_chunk(&mut form_body, b"METa", meta);
        }
        for (_, page_djvu) in pages {
            // Strip "AT&T" header so each page becomes a nested FORM:DJVU sub-chunk.
            let sub = &page_djvu[4..];
            form_body.extend_from_slice(sub);
            if !sub.len().is_multiple_of(2) {
                form_body.push(0);
            }
        }

        let mut file = Vec::new();
        file.extend_from_slice(b"AT&T");
        file.extend_from_slice(b"FORM");
        file.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
        file.extend_from_slice(&form_body);
        file
    }

    fn build_indirect_djvm(component_names: &[&str]) -> Vec<u8> {
        let dirm = build_dirm_chunk(component_names, false);
        let mut form_body = Vec::new();
        form_body.extend_from_slice(b"DJVM");
        push_iff_chunk(&mut form_body, b"DIRM", &dirm);
        let mut file = Vec::new();
        file.extend_from_slice(b"AT&T");
        file.extend_from_slice(b"FORM");
        file.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
        file.extend_from_slice(&form_body);
        file
    }

    /// Builds a richly textured 192x256 JPEG background so JPEG q=55 + 100 DPI downscale
    /// compresses dramatically smaller than Lossless Flate RGB.
    fn build_textured_bgjp() -> Vec<u8> {
        let w = 192u32;
        let h = 256u32;
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 3) as usize;
                let wave = ((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 0x3f) as u8;
                rgb[idx] = 180u8.saturating_add(wave / 2);
                rgb[idx + 1] = 150u8.saturating_add(((x + y) % 60) as u8);
                rgb[idx + 2] = 140u8.saturating_add(wave);
            }
        }
        encode_rgb_jpeg(&rgb, w, h, 95).expect("encode textured bgjp")
    }

    fn build_rich_two_page_djvu() -> Vec<u8> {
        let sjbz = &SAMPLE_BILEVEL_DJVU[42..];
        let info = build_info_chunk(192, 256, 300);
        let bgjp = build_textured_bgjp();
        let txta1 = build_txta_chunk(&[
            ("Hello", 12, 200, 48, 22),
            ("DjVu", 68, 200, 44, 22),
            ("World", 120, 200, 52, 22),
        ]);
        let txta2 = build_txta_chunk(&[("Second", 14, 190, 62, 22), ("Page", 84, 190, 48, 22)]);
        let anta = br#"(maparea "https://example.org" "Example" (rect 10 20 80 30))"#;

        let page1 = build_single_page_djvu(&[
            (b"INFO", &info),
            (b"Sjbz", sjbz),
            (b"BGjp", &bgjp),
            (b"TXTa", &txta1),
            (b"ANTa", anta),
        ]);
        let page2 = build_single_page_djvu(&[
            (b"INFO", &info),
            (b"Sjbz", sjbz),
            (b"BGjp", &bgjp),
            (b"TXTa", &txta2),
        ]);

        build_bundled_djvm(
            &[("p001.djvu", page1), ("p002.djvu", page2)],
            &[("Chapter 1", "#1"), ("Chapter 2", "#2")],
            Some(br#"(metadata (title "Synthetic DjVu Book") (author "Test Author"))"#),
        )
    }

    #[test]
    fn converts_djvu_to_pdf_across_all_four_presets_and_verifies_with_mupdf() {
        let dir = make_temp_dir("presets");
        let input = dir.join("book.djvu");
        fs::write(&input, build_rich_two_page_djvu()).expect("write book.djvu");

        let presets = [
            ("ultra", DjvuPdfPreset::UltraSmall),
            ("balanced", DjvuPdfPreset::Balanced),
            ("clarity", DjvuPdfPreset::HighClarity),
            ("lossless", DjvuPdfPreset::Lossless),
        ];

        let mut sizes = BTreeMap::new();

        for (tag, preset) in presets {
            let output = dir.join(format!("out-{tag}.pdf"));
            let opts = DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                preset,
                ..DjvuConvertOptions::default()
            };
            let report = convert_djvu_file(&input, &output, &opts, None, None)
                .unwrap_or_else(|e| panic!("preset {tag} failed: {e}"));

            assert_eq!(report.total_pages, 2);
            assert_eq!(report.converted_pages, 2);
            assert_eq!(report.mrc_pages, 2);
            assert_eq!(report.pages_ocred, 0);
            assert!(report.output_bytes > 0);
            sizes.insert(tag, report.output_bytes);

            let doc = ecclesia_mupdf::Document::open(&output)
                .unwrap_or_else(|e| panic!("MuPDF failed to open {tag} PDF: {e}"));
            assert_eq!(doc.page_count().expect("page_count"), 2);

            let p0 = doc.load_page(0).expect("load page 0");
            let text0 = p0.text(None).expect("stext 0").text().expect("text 0");
            assert!(
                text0.contains("Hello") && text0.contains("DjVu") && text0.contains("World"),
                "preset {tag}: expected embedded text on page 0, got: {text0:?}"
            );

            let pix = p0
                .render(
                    &ecclesia_mupdf::Matrix::IDENTITY,
                    ecclesia_mupdf::Background::White,
                )
                .expect("render page 0");
            assert!(pix.width() > 0 && pix.height() > 0);

            let outline = doc.outline().expect("read outline");
            assert_eq!(outline.len(), 2, "preset {tag}: expected 2 outline items");
            assert_eq!(outline[0].title, "Chapter 1");
            assert_eq!(outline[1].title, "Chapter 2");
        }

        assert!(
            sizes["ultra"] < sizes["lossless"],
            "expected UltraSmall ({} B) < Lossless ({} B)",
            sizes["ultra"],
            sizes["lossless"]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn converts_djvu_to_all_supported_formats() {
        let dir = make_temp_dir("all-formats");
        let input = dir.join("book.djvu");
        fs::write(&input, build_rich_two_page_djvu()).expect("write book.djvu");

        // 1. Fixed-layout EPUB 3
        let epub_fixed = dir.join("fixed.epub");
        let rep = convert_djvu_file(
            &input,
            &epub_fixed,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Epub,
                epub_layout: EpubLayout::Fixed,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("fixed epub");
        assert_eq!(rep.converted_pages, 2);
        {
            let bytes = fs::read(&epub_fixed).expect("read fixed epub");
            let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open fixed epub zip");
            let mut mime = zip.by_index(0).expect("entry 0");
            assert_eq!(mime.name().expect("entry 0 name").as_ref(), "mimetype");
            assert_eq!(mime.compression(), CompressionMethod::Stored);
            let mut mime_str = String::new();
            mime.read_to_string(&mut mime_str).expect("read mimetype");
            assert_eq!(mime_str, "application/epub+zip");
            drop(mime);

            let mut opf = String::new();
            zip.by_name("OEBPS/content.opf")
                .expect("content.opf")
                .read_to_string(&mut opf)
                .expect("read opf");
            assert!(opf.contains("rendition:layout"));
            assert!(opf.contains("pre-paginated"));

            let mut nav = String::new();
            zip.by_name("OEBPS/nav.xhtml")
                .expect("nav.xhtml")
                .read_to_string(&mut nav)
                .expect("read nav");
            assert!(nav.contains("Chapter 1"));
            assert!(nav.contains("Chapter 2"));

            let mut page1_html = String::new();
            zip.by_name("OEBPS/pages/page-0001.xhtml")
                .expect("page-0001.xhtml")
                .read_to_string(&mut page1_html)
                .expect("read page 1 xhtml");
            assert!(page1_html.contains("Hello"));
            assert!(page1_html.contains("https://example.org"));
        }

        // 2. Reflowable EPUB 3
        let epub_reflow = dir.join("reflow.epub");
        convert_djvu_file(
            &input,
            &epub_reflow,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Epub,
                epub_layout: EpubLayout::Reflowable,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("reflowable epub");
        {
            let bytes = fs::read(&epub_reflow).expect("read reflow epub");
            let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open reflow epub zip");
            assert_eq!(
                zip.by_index(0)
                    .expect("entry 0")
                    .name()
                    .expect("entry 0 name")
                    .as_ref(),
                "mimetype"
            );
            let mut opf = String::new();
            zip.by_name("OEBPS/content.opf")
                .expect("content.opf")
                .read_to_string(&mut opf)
                .expect("read opf");
            assert!(opf.contains("reflowable"));
            assert!(!opf.contains("pre-paginated"));

            let mut chap1 = String::new();
            zip.by_name("OEBPS/chapter-0001.xhtml")
                .expect("chapter-0001.xhtml")
                .read_to_string(&mut chap1)
                .expect("read chap1");
            assert!(chap1.contains("<p>") && chap1.contains("Hello"));
        }

        // 3. CBZ
        let cbz_path = dir.join("book.cbz");
        convert_djvu_file(
            &input,
            &cbz_path,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Cbz,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("cbz");
        {
            let bytes = fs::read(&cbz_path).expect("read cbz");
            let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open cbz zip");
            assert!(zip.by_name("page-0001.jpg").is_ok());
            assert!(zip.by_name("page-0002.jpg").is_ok());
            let mut comic_info = String::new();
            zip.by_name("ComicInfo.xml")
                .expect("ComicInfo.xml")
                .read_to_string(&mut comic_info)
                .expect("read ComicInfo.xml");
            assert!(comic_info.contains("<Title>Synthetic DjVu Book</Title>"));
        }

        // 4. Multi-page TIFF verified via MuPDF
        let tiff_path = dir.join("book.tiff");
        convert_djvu_file(
            &input,
            &tiff_path,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Tiff,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("tiff");
        {
            let tiff_doc = ecclesia_mupdf::Document::open(&tiff_path).expect("MuPDF open TIFF");
            assert_eq!(tiff_doc.page_count().expect("tiff page_count"), 2);
        }

        // 5. PNG directory
        let png_dir = dir.join("png-pages");
        let png_rep = convert_djvu_file(
            &input,
            &png_dir,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Png,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("png");
        assert!(png_rep.output_bytes > 0);
        {
            let png_bytes = fs::read(png_dir.join("page-0001.png")).expect("read page-0001.png");
            let decoder = png::Decoder::new(Cursor::new(png_bytes));
            let reader = decoder.read_info().expect("decode png");
            assert_eq!(reader.info().width, 192);
            assert_eq!(reader.info().height, 256);
        }

        // 6. JPEG directory
        let jpg_dir = dir.join("jpg-pages");
        convert_djvu_file(
            &input,
            &jpg_dir,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Jpeg,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("jpeg");
        {
            let jpg_bytes = fs::read(jpg_dir.join("page-0001.jpg")).expect("read page-0001.jpg");
            let img = image::load_from_memory(&jpg_bytes).expect("decode jpeg");
            assert_eq!((img.width(), img.height()), (192, 256));
        }

        // 7. WebP directory decoded via image_webp::WebPDecoder
        let webp_dir = dir.join("webp-pages");
        convert_djvu_file(
            &input,
            &webp_dir,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Webp,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("webp");
        {
            let webp_bytes =
                fs::read(webp_dir.join("page-0001.webp")).expect("read page-0001.webp");
            let decoder =
                image_webp::WebPDecoder::new(Cursor::new(webp_bytes)).expect("decode webp");
            assert_eq!(decoder.dimensions(), (192, 256));
        }

        // 8. Text
        let txt_path = dir.join("book.txt");
        convert_djvu_file(
            &input,
            &txt_path,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Text,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("text");
        let txt = fs::read_to_string(&txt_path).expect("read txt");
        assert!(txt.contains("Hello DjVu World"));
        assert!(txt.contains("Second Page"));

        // 9. Markdown
        let md_path = dir.join("book.md");
        convert_djvu_file(
            &input,
            &md_path,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Markdown,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("markdown");
        let md = fs::read_to_string(&md_path).expect("read md");
        assert!(md.contains("# Synthetic DjVu Book"));
        assert!(md.contains("## Contents"));
        assert!(md.contains("[Chapter 1](#page-1)"));
        assert!(md.contains("Hello DjVu World"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_missing_and_force_modes_inject_searchable_text_with_inverse_deskew() {
        // 1. Verify inverse_rotate_ocr_box at 0 deg and non-zero skew round-trip.
        let (box0, ang0) = inverse_rotate_ocr_box([10.0, 20.0, 90.0, 40.0], 200.0, 300.0, 0.0);
        assert_eq!(box0, [10.0, 20.0, 90.0, 40.0]);
        assert_eq!(ang0, 0.0);

        for skew in [4.0f32, -3.5f32] {
            let img_w = 400.0f32;
            let img_h = 600.0f32;
            let cx = img_w * 0.5;
            let cy = img_h * 0.5;
            let native_cx = 130.0f32;
            let native_cy = 210.0f32;
            // Forward-rotate native center by -skew (matching preprocess_image).
            let (sin, cos) = skew.to_radians().sin_cos();
            let dx = native_cx - cx;
            let dy = native_cy - cy;
            let deskew_cx = dx * cos + dy * sin + cx;
            let deskew_cy = -dx * sin + dy * cos + cy;

            let deskew_box = [
                deskew_cx - 25.0,
                deskew_cy - 10.0,
                deskew_cx + 25.0,
                deskew_cy + 10.0,
            ];
            let (restored, angle_deg) = inverse_rotate_ocr_box(deskew_box, img_w, img_h, skew);
            let restored_cx = (restored[0] + restored[2]) * 0.5;
            let restored_cy = (restored[1] + restored[3]) * 0.5;
            assert!(
                (restored_cx - native_cx).abs() < 1e-3,
                "skew {skew}: restored_cx {restored_cx} != native_cx {native_cx}"
            );
            assert!(
                (restored_cy - native_cy).abs() < 1e-3,
                "skew {skew}: restored_cy {restored_cy} != native_cy {native_cy}"
            );
            assert!((angle_deg - (-skew)).abs() < 1e-5);
        }

        // 2. Test MissingTextOnly on textless vs text-bearing DjVu, and ForceAll across PDF, EPUB, TXT.
        let dir = make_temp_dir("ocr");
        let textless_djvu = dir.join("scan.djvu");
        fs::write(&textless_djvu, SAMPLE_BILEVEL_DJVU).expect("write scan.djvu");

        let info = build_info_chunk(192, 256, 300);
        let txta = build_txta_chunk(&[("Embedded", 15, 200, 70, 20), ("Text", 95, 200, 45, 20)]);
        let with_text_djvu = dir.join("with_text.djvu");
        fs::write(
            &with_text_djvu,
            build_single_page_djvu(&[
                (b"INFO", &info),
                (b"Sjbz", &SAMPLE_BILEVEL_DJVU[42..]),
                (b"TXTa", &txta),
            ]),
        )
        .expect("write with_text.djvu");

        let ocr_text = "Recognized DjVu Text";

        // MissingTextOnly on textless scan -> runs OCR and injects searchable text into PDF.
        let missing_pdf = dir.join("missing.pdf");
        let rep_missing = convert_djvu_file(
            &textless_djvu,
            &missing_pdf,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                ocr_mode: DjvuOcrMode::MissingTextOnly,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("missing ocr pdf");
        assert_eq!(rep_missing.pages_ocred, 1);
        let doc = ecclesia_mupdf::Document::open(&missing_pdf).expect("open missing.pdf");
        let extracted = doc
            .load_page(0)
            .expect("page 0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(
            extracted.contains("Recognized")
                && extracted.contains("DjVu")
                && extracted.contains("Text"),
            "expected OCR text in PDF, got: {extracted:?}"
        );

        // MissingTextOnly on text-bearing page -> skips OCR and preserves embedded text.
        let skipped_pdf = dir.join("skipped.pdf");
        let rep_skipped = convert_djvu_file(
            &with_text_djvu,
            &skipped_pdf,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                ocr_mode: DjvuOcrMode::MissingTextOnly,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("skipped ocr pdf");
        assert_eq!(rep_skipped.pages_ocred, 0);
        let doc_skip = ecclesia_mupdf::Document::open(&skipped_pdf).expect("open skipped.pdf");
        let skip_text = doc_skip
            .load_page(0)
            .expect("page 0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(skip_text.contains("Embedded"));
        assert!(!skip_text.contains("Recognized"));

        // ForceAll on text-bearing page -> overrides text in PDF, Fixed EPUB, Reflowable EPUB, and TXT.
        let force_pdf = dir.join("force.pdf");
        let rep_force = convert_djvu_file(
            &with_text_djvu,
            &force_pdf,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                ocr_mode: DjvuOcrMode::ForceAll,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("force ocr pdf");
        assert_eq!(rep_force.pages_ocred, 1);
        let doc_force = ecclesia_mupdf::Document::open(&force_pdf).expect("open force.pdf");
        let force_text = doc_force
            .load_page(0)
            .expect("page 0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(force_text.contains("Recognized") && force_text.contains("DjVu"));

        // Fixed EPUB with ForceAll OCR
        let force_fixed_epub = dir.join("force-fixed.epub");
        convert_djvu_file(
            &with_text_djvu,
            &force_fixed_epub,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Epub,
                epub_layout: EpubLayout::Fixed,
                ocr_mode: DjvuOcrMode::ForceAll,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("force fixed epub");
        {
            let bytes = fs::read(&force_fixed_epub).expect("read force fixed epub");
            let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
            let mut html = String::new();
            zip.by_name("OEBPS/pages/page-0001.xhtml")
                .expect("page 1")
                .read_to_string(&mut html)
                .expect("read html");
            assert!(html.contains("Recognized") && html.contains("DjVu"));
        }

        // Reflowable EPUB with ForceAll OCR
        let force_reflow_epub = dir.join("force-reflow.epub");
        convert_djvu_file(
            &with_text_djvu,
            &force_reflow_epub,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Epub,
                epub_layout: EpubLayout::Reflowable,
                ocr_mode: DjvuOcrMode::ForceAll,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("force reflow epub");
        {
            let bytes = fs::read(&force_reflow_epub).expect("read force reflow epub");
            let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
            let mut html = String::new();
            zip.by_name("OEBPS/chapter-0001.xhtml")
                .expect("chapter 1")
                .read_to_string(&mut html)
                .expect("read html");
            assert!(html.contains(ocr_text));
        }

        // TXT with ForceAll OCR
        let force_txt = dir.join("force.txt");
        convert_djvu_file(
            &with_text_djvu,
            &force_txt,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Text,
                ocr_mode: DjvuOcrMode::ForceAll,
                ocr_backend: DjvuOcrBackend::Test(ocr_text.to_owned()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("force txt");
        let txt_content = fs::read_to_string(&force_txt).expect("read force txt");
        assert!(txt_content.contains(ocr_text));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn indirect_djvu_resolves_siblings_confines_to_root_and_batch_skips_components() {
        let dir = make_temp_dir("indirect");
        let book_dir = dir.join("book");
        fs::create_dir_all(&book_dir).expect("create book_dir");

        let page1 = book_dir.join("page1.djvu");
        fs::write(&page1, SAMPLE_BILEVEL_DJVU).expect("write page1.djvu");

        let index_path = book_dir.join("book.djvu");
        fs::write(&index_path, build_indirect_djvm(&["page1.djvu"])).expect("write book.djvu");

        // discover_djvu_inputs must return ONLY the index, skipping sibling component page1.djvu.
        let discovered =
            discover_djvu_inputs(std::slice::from_ref(&book_dir), false).expect("discover");
        assert_eq!(
            discovered.len(),
            1,
            "expected only index, got {discovered:?}"
        );
        assert_eq!(discovered[0].file_name(), index_path.file_name());

        // convert_djvu_batch converts the indirect book exactly once.
        let out_dir = dir.join("out");
        let batch = convert_djvu_batch(
            std::slice::from_ref(&book_dir),
            &out_dir,
            false,
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                allowed_root: Some(dir.clone()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect("batch convert indirect");
        assert_eq!(batch.succeeded, 1);
        assert_eq!(batch.failed, 0);
        assert_eq!(batch.outcomes.len(), 1);
        let out_pdf = batch.outcomes[0].output.as_ref().expect("batch output pdf");
        let mupdf = ecclesia_mupdf::Document::open(out_pdf).expect("open batch pdf");
        assert_eq!(mupdf.page_count().expect("page_count"), 1);

        // Indirect index referencing "../escape.djvu" must fail with PathTraversal under allowed_root.
        let evil_dir = dir.join("evil");
        fs::create_dir_all(&evil_dir).expect("create evil_dir");
        fs::write(dir.join("escape.djvu"), SAMPLE_BILEVEL_DJVU).expect("write escape.djvu");
        let evil_index = evil_dir.join("evil.djvu");
        fs::write(&evil_index, build_indirect_djvm(&["../escape.djvu"])).expect("write evil.djvu");

        let err = convert_djvu_file(
            &evil_index,
            &evil_dir.join("evil.pdf"),
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Pdf,
                allowed_root: Some(evil_dir.clone()),
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect_err("path traversal must fail");
        assert!(
            matches!(err, DjvuConvertError::PathTraversal(_)),
            "expected PathTraversal, got {err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_input_and_cancellation_fail_cleanly_without_leaving_temp_files() {
        let dir = make_temp_dir("errors-cancel");

        // 1. Truncated / garbage input -> Decode error, zero leftover .tmp files.
        let corrupt = dir.join("corrupt.djvu");
        fs::write(&corrupt, b"NOT_A_VALID_DJVU_FILE").expect("write corrupt.djvu");
        let corrupt_out = dir.join("corrupt.pdf");
        let err = convert_djvu_file(
            &corrupt,
            &corrupt_out,
            &DjvuConvertOptions::default(),
            None,
            None,
        )
        .expect_err("corrupt input must fail");
        assert!(
            matches!(err, DjvuConvertError::Decode(_)),
            "expected Decode error, got {err:?}"
        );
        assert!(!corrupt_out.exists());

        // 2. Zero-dimension (0x0) INFO chunk page -> Decode error without panicking.
        let zero_dim_info = build_info_chunk(0, 0, 300);
        let zero_dim = dir.join("zero_dim.djvu");
        fs::write(
            &zero_dim,
            build_single_page_djvu(&[(b"INFO", &zero_dim_info)]),
        )
        .expect("write zero_dim.djvu");
        let zero_dim_pdf_err = convert_djvu_file(
            &zero_dim,
            &dir.join("zero_dim.pdf"),
            &DjvuConvertOptions::default(),
            None,
            None,
        )
        .expect_err("0x0 DjVu page must fail for PDF");
        assert!(
            matches!(zero_dim_pdf_err, DjvuConvertError::Decode(_)),
            "expected Decode error for 0x0 PDF, got {zero_dim_pdf_err:?}"
        );
        let zero_dim_txt_err = convert_djvu_file(
            &zero_dim,
            &dir.join("zero_dim.txt"),
            &DjvuConvertOptions {
                format: DjvuOutputFormat::Text,
                ..DjvuConvertOptions::default()
            },
            None,
            None,
        )
        .expect_err("0x0 DjVu page must fail for Text");
        assert!(
            matches!(zero_dim_txt_err, DjvuConvertError::Decode(_)),
            "expected Decode error for 0x0 Text, got {zero_dim_txt_err:?}"
        );

        // 3. DjVu page missing its INFO chunk -> Decode error without panicking.
        let missing_info = dir.join("missing_info.djvu");
        fs::write(
            &missing_info,
            build_single_page_djvu(&[(b"Sjbz", &SAMPLE_BILEVEL_DJVU[42..])]),
        )
        .expect("write missing_info.djvu");
        let missing_info_err = convert_djvu_file(
            &missing_info,
            &dir.join("missing_info.pdf"),
            &DjvuConvertOptions::default(),
            None,
            None,
        )
        .expect_err("missing INFO chunk must fail");
        assert!(
            matches!(missing_info_err, DjvuConvertError::Decode(_)),
            "expected Decode error for missing INFO, got {missing_info_err:?}"
        );

        // 4. Pre-set cancellation flag -> Cancelled error, zero leftover .tmp files.
        let valid = dir.join("valid.djvu");
        fs::write(&valid, SAMPLE_BILEVEL_DJVU).expect("write valid.djvu");
        let cancel_out = dir.join("cancelled.pdf");
        let cancel = AtomicBool::new(true);
        let cancel_err = convert_djvu_file(
            &valid,
            &cancel_out,
            &DjvuConvertOptions::default(),
            None,
            Some(&cancel),
        )
        .expect_err("cancelled conversion must fail");
        assert!(
            matches!(cancel_err, DjvuConvertError::Cancelled),
            "expected Cancelled, got {cancel_err:?}"
        );
        assert!(!cancel_out.exists());

        // Verify zero leftover .tmp files in output directory.
        let leftover_tmps: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "unexpected leftover .tmp files: {leftover_tmps:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_rejects_inputs_outside_allowed_root() {
        let dir = make_temp_dir("batch-confinement");
        let allowed_root = dir.join("allowed");
        let out_dir = allowed_root.join("out");
        let outside_empty_dir = dir.join("outside-empty");
        let outside_file = dir.join("outside.djvu");
        fs::create_dir_all(&allowed_root).expect("create allowed_root");
        fs::create_dir_all(&outside_empty_dir).expect("create outside_empty_dir");
        fs::write(&outside_file, SAMPLE_BILEVEL_DJVU).expect("write outside.djvu");

        let opts = DjvuConvertOptions {
            format: DjvuOutputFormat::Pdf,
            allowed_root: Some(allowed_root),
            ..DjvuConvertOptions::default()
        };

        let dir_err = convert_djvu_batch(
            std::slice::from_ref(&outside_empty_dir),
            &out_dir,
            false,
            &opts,
            None,
            None,
        )
        .expect_err("empty directory outside allowed_root must fail");
        assert!(
            matches!(dir_err, DjvuConvertError::PathTraversal(_)),
            "expected PathTraversal for outside empty dir, got {dir_err:?}"
        );

        let file_err = convert_djvu_batch(
            std::slice::from_ref(&outside_file),
            &out_dir,
            false,
            &opts,
            None,
            None,
        )
        .expect_err("file outside allowed_root must fail");
        assert!(
            matches!(file_err, DjvuConvertError::PathTraversal(_)),
            "expected PathTraversal for outside file, got {file_err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_picks_unique_numbered_name_instead_of_overwriting_existing_pdf() {
        let dir = make_temp_dir("unique-naming");
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        fs::create_dir_all(&in_dir).expect("create in_dir");
        fs::create_dir_all(&out_dir).expect("create out_dir");

        let existing = out_dir.join("book.pdf");
        let sentinel = b"EXISTING USER PDF MUST NOT BE OVERWRITTEN";
        fs::write(&existing, sentinel).expect("write existing book.pdf");

        let mut used = HashSet::new();
        let first = allocate_batch_output_path(
            &out_dir,
            &in_dir.join("book.djvu"),
            DjvuOutputFormat::Pdf,
            &mut used,
        );
        assert_eq!(first, out_dir.join("book (2).pdf"));
        let second = allocate_batch_output_path(
            &out_dir,
            &in_dir.join("book.djvu"),
            DjvuOutputFormat::Pdf,
            &mut used,
        );
        assert_eq!(second, out_dir.join("book (3).pdf"));

        let djvu_in = in_dir.join("book.djvu");
        fs::write(&djvu_in, SAMPLE_BILEVEL_DJVU).expect("write book.djvu");
        let batch = convert_djvu_batch(
            std::slice::from_ref(&djvu_in),
            &out_dir,
            false,
            &DjvuConvertOptions::default(),
            None,
            None,
        )
        .expect("batch convert");
        assert_eq!(batch.succeeded, 1);
        assert_eq!(
            batch.outcomes[0].output.as_deref(),
            Some(out_dir.join("book (2).pdf").as_path())
        );
        assert_eq!(
            fs::read(&existing).expect("read existing book.pdf"),
            sentinel,
            "existing book.pdf must remain untouched"
        );
        assert!(out_dir.join("book (2).pdf").is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
