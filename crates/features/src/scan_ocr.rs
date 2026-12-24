//! Scan enhancement pipeline, OCR suspect reviewer, and batch OCR queue
//! (Tools 15 and 16).
//!
//! Provides pure-Rust raster scan cleanup (projection-profile deskew, 3x3 median despeckle,
//! local illumination shadow removal, adaptive background whitening, histogram contrast stretch,
//! and bounding-box margin trimming) alongside interactive OCR suspect review and multi-file
//! batch OCR orchestration.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use ecclesia_mupdf::{Background, Document, Matrix, PageRect};

use crate::ocr::{
    AutoOcrEngine, ExistingTextPolicy, OcrConfig, OcrEngine, OcrPageResult, ocr_pdf_bytes,
};
use crate::pdf_obj::build_raster_pdf;
use crate::pro_edit::{TextStyleOverride, apply_text_block_edit};

/// Error returned by scan enhancement or OCR review/batch operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum ScanOcrError {
    /// Failed to read or write a file or directory.
    Io(String),
    /// MuPDF could not open or render the PDF.
    Document(String),
    /// OCR engine or PDF rewrite failed.
    Ocr(String),
    /// Invalid image buffer or options.
    InvalidInput(String),
}

impl fmt::Display for ScanOcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "scan/OCR I/O error: {msg}"),
            Self::Document(msg) => write!(f, "scan/OCR document error: {msg}"),
            Self::Ocr(msg) => write!(f, "scan/OCR processing error: {msg}"),
            Self::InvalidInput(msg) => write!(f, "scan/OCR invalid input: {msg}"),
        }
    }
}

impl std::error::Error for ScanOcrError {}

/// Convenience result alias for scan enhancement and OCR workflows.
pub type Result<T> = std::result::Result<T, ScanOcrError>;

/// Configurable filters for pure-Rust scanned document enhancement (Tool 15).
#[derive(Debug, Clone, PartialEq)]
pub struct ScanEnhanceOptions {
    /// Detect text-line skew via horizontal projection profile and rotate back to level.
    pub auto_deskew: bool,
    /// Apply a 3x3 median filter to suppress scanner dust and salt-and-pepper speckles.
    pub despeckle: bool,
    /// Lift near-white paper backgrounds to clean white while preserving ink strokes.
    pub background_cleanup: bool,
    /// Stretch luminance contrast across the 2nd to 98th percentile range.
    pub adaptive_contrast: bool,
    /// Estimate local illumination with a separable box filter and divide out spine shadows.
    pub remove_shadows: bool,
    /// Trim uniform scanner borders and excessive outer margins around page content.
    pub auto_crop_edges: bool,
    /// Rasterization resolution in DPI used by [`enhance_scanned_pdf`].
    pub render_dpi: f32,
}

impl Default for ScanEnhanceOptions {
    fn default() -> Self {
        Self {
            auto_deskew: true,
            despeckle: true,
            background_cleanup: true,
            adaptive_contrast: true,
            remove_shadows: true,
            auto_crop_edges: true,
            render_dpi: 150.0,
        }
    }
}

/// Output raster and diagnostics returned by [`enhance_scan_rgba`].
#[derive(Debug, Clone, PartialEq)]
pub struct EnhancedRaster {
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
    /// Tightly packed 8-bit RGBA pixels (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Detected skew angle in degrees (positive = clockwise skew that was corrected).
    pub detected_skew_deg: f32,
    /// Cropped pixel counts `[left, top, right, bottom]`.
    pub cropped_margins_px: [u32; 4],
}

/// Summary returned by [`enhance_scanned_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScanEnhanceReport {
    /// Total number of pages enhanced and written to the output PDF.
    pub pages_processed: usize,
    /// Mean absolute detected skew angle across pages, in degrees.
    pub average_skew_deg: f32,
    /// Per-page detected skew angles in degrees.
    pub page_skew_degs: Vec<f32>,
    /// Output PDF file size in bytes.
    pub output_bytes: usize,
}

/// Enhances an 8-bit RGBA scanned page buffer in pure Rust using projection-profile deskew,
/// 3x3 median despeckle, shadow normalization, background whitening, adaptive contrast stretch,
/// and bounding-box edge trimming.
#[must_use]
pub fn enhance_scan_rgba(rgba: &[u8], w: u32, h: u32, opts: &ScanEnhanceOptions) -> EnhancedRaster {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || rgba.len() < expected {
        return EnhancedRaster {
            width: w,
            height: h,
            rgba: rgba.to_vec(),
            detected_skew_deg: 0.0,
            cropped_margins_px: [0; 4],
        };
    }

    let mut cur_w = w;
    let mut cur_h = h;
    let mut buf = rgba[..expected].to_vec();
    let mut detected_skew_deg = 0.0f32;

    if opts.auto_deskew && cur_w >= 16 && cur_h >= 16 {
        let angle = detect_skew_angle_deg(&buf, cur_w, cur_h);
        detected_skew_deg = angle;
        if angle.abs() >= 0.25 {
            buf = rotate_rgba_bilinear(&buf, cur_w, cur_h, -angle);
        }
    }

    if opts.despeckle && cur_w >= 3 && cur_h >= 3 {
        buf = median_3x3_rgba(&buf, cur_w, cur_h);
    }

    if opts.remove_shadows && cur_w >= 8 && cur_h >= 8 {
        remove_shadows_in_place(&mut buf, cur_w, cur_h);
    }

    if opts.adaptive_contrast {
        stretch_contrast_in_place(&mut buf);
    }

    if opts.background_cleanup {
        whiten_background_in_place(&mut buf);
    }

    let mut cropped_margins_px = [0u32; 4];
    if opts.auto_crop_edges && cur_w >= 12 && cur_h >= 12 {
        let (nw, nh, cropped, margins) = auto_crop_rgba(&buf, cur_w, cur_h);
        cur_w = nw;
        cur_h = nh;
        buf = cropped;
        cropped_margins_px = margins;
    }

    EnhancedRaster {
        width: cur_w,
        height: cur_h,
        rgba: buf,
        detected_skew_deg,
        cropped_margins_px,
    }
}

/// Renders every page of `pdf_path`, applies [`enhance_scan_rgba`] with `opts`, and writes a
/// clean compressed PDF to `out_path`.
///
/// # Errors
///
/// Returns [`ScanOcrError`] if `pdf_path` cannot be opened, rendered, or written to `out_path`.
pub fn enhance_scanned_pdf(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    opts: &ScanEnhanceOptions,
) -> Result<ScanEnhanceReport> {
    let doc =
        Document::open(pdf_path.as_ref()).map_err(|e| ScanOcrError::Document(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| ScanOcrError::Document(e.to_string()))?;
    if count == 0 {
        return Err(ScanOcrError::InvalidInput("PDF has zero pages".to_owned()));
    }

    let dpi = opts.render_dpi.clamp(72.0, 300.0);
    let scale = dpi / 72.0;
    let ctm = Matrix::scale(scale, scale);

    let mut pages_out = Vec::with_capacity(count);
    let mut skews = Vec::with_capacity(count);

    for idx in 0..count {
        let page = doc
            .load_page(idx)
            .map_err(|e| ScanOcrError::Document(e.to_string()))?;
        let bounds = page
            .bounds()
            .map_err(|e| ScanOcrError::Document(e.to_string()))?;
        let pix = page
            .render(&ctm, Background::White)
            .map_err(|e| ScanOcrError::Document(e.to_string()))?;
        let rgba = pixmap_to_rgba(&pix);
        let enhanced = enhance_scan_rgba(&rgba, pix.width(), pix.height(), opts);
        skews.push(enhanced.detected_skew_deg);

        let mut rgb =
            Vec::with_capacity((enhanced.width as usize) * (enhanced.height as usize) * 3);
        for px in enhanced.rgba.as_chunks::<4>().0 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }

        let w_pt = bounds.width().max(1.0);
        let h_pt = bounds.height().max(1.0);
        pages_out.push((enhanced.width, enhanced.height, w_pt, h_pt, rgb));
    }

    let pdf_bytes = build_raster_pdf(&pages_out).map_err(ScanOcrError::Ocr)?;
    fs::write(out_path.as_ref(), &pdf_bytes).map_err(|e| ScanOcrError::Io(e.to_string()))?;

    let avg_skew = if skews.is_empty() {
        0.0
    } else {
        skews.iter().map(|a| a.abs()).sum::<f32>() / (skews.len() as f32)
    };

    Ok(ScanEnhanceReport {
        pages_processed: count,
        average_skew_deg: avg_skew,
        page_skew_degs: skews,
        output_bytes: pdf_bytes.len(),
    })
}

// ---------------------------------------------------------------------------
// Tool 16: OCR Output Mode, Suspect Reviewer & Batch Folder Queue
// ---------------------------------------------------------------------------

/// Output mode for OCR text recognition (Tool 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum OcrMode {
    /// Keep the original scanned page image and overlay an invisible searchable text layer (`3 Tr`).
    #[default]
    SearchableImage,
    /// Generate editable visible text pages from recognized OCR text.
    EditableText,
}

/// One low-confidence or potentially misrecognized OCR word queued for user review.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrSuspect {
    /// Stable suspect identifier within its [`OcrReviewSession`].
    pub id: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Word bounding box in top-down page points.
    pub bbox: PageRect,
    /// Raw recognized word string.
    pub raw_word: String,
    /// Normalized confidence in `0.0..=1.0`.
    pub confidence: f32,
    /// Automated cleanup suggestion for the user.
    pub suggestion: String,
    /// Whether the user has accepted or corrected this suspect.
    pub resolved: bool,
    /// Final user-confirmed text (`None` while unresolved).
    pub accepted_text: Option<String>,
}

/// Interactive session for reviewing and correcting low-confidence OCR suspects (Tool 16).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrReviewSession {
    /// Active OCR output mode.
    pub mode: OcrMode,
    /// Normalized confidence threshold (`0.0..=1.0`) below which words are flagged as suspects.
    pub confidence_threshold: f32,
    /// Ordered list of suspect words.
    pub suspects: Vec<OcrSuspect>,
}

impl OcrReviewSession {
    /// Builds a review session from structured [`OcrPageResult`] outputs, flagging words whose
    /// normalized confidence (`confidence / 100.0`) falls below `confidence_threshold`.
    #[must_use]
    pub fn from_ocr_pages(
        pages: &[OcrPageResult],
        mode: OcrMode,
        confidence_threshold: f32,
    ) -> Self {
        let thresh = confidence_threshold.clamp(0.0, 1.0);
        let mut suspects = Vec::new();
        let mut next_id = 0usize;

        for page in pages {
            let w_scale = 612.0 / (page.image_width.max(1) as f32);
            let h_scale = 792.0 / (page.image_height.max(1) as f32);
            for word in &page.words {
                let norm_conf = (word.confidence / 100.0).clamp(0.0, 1.0);
                if norm_conf < thresh && !word.text.trim().is_empty() {
                    let suggestion = suggest_ocr_cleanup(&word.text);
                    suspects.push(OcrSuspect {
                        id: next_id,
                        page: page.page_index,
                        bbox: PageRect {
                            x0: word.left_px * w_scale,
                            y0: word.top_px * h_scale,
                            x1: word.right_px * w_scale,
                            y1: word.bottom_px * h_scale,
                        },
                        raw_word: word.text.clone(),
                        confidence: norm_conf,
                        suggestion,
                        resolved: false,
                        accepted_text: None,
                    });
                    next_id += 1;
                }
            }
        }

        Self {
            mode,
            confidence_threshold: thresh,
            suspects,
        }
    }

    /// Scans an existing PDF's extracted text for heuristic OCR suspects (mixed letter/digit
    /// confusions such as `0`/`O` or `1`/`l`, stray symbols inside words, or replacement glyphs).
    ///
    /// # Errors
    ///
    /// Returns [`ScanOcrError::Document`] if MuPDF cannot open or read `pdf_path`.
    pub fn from_pdf_text(
        pdf_path: impl AsRef<Path>,
        mode: OcrMode,
        confidence_threshold: f32,
    ) -> Result<Self> {
        let doc =
            Document::open(pdf_path.as_ref()).map_err(|e| ScanOcrError::Document(e.to_string()))?;
        let count = doc
            .page_count()
            .map_err(|e| ScanOcrError::Document(e.to_string()))?;
        let thresh = confidence_threshold.clamp(0.0, 1.0);
        let mut suspects = Vec::new();
        let mut next_id = 0usize;

        for page_idx in 0..count {
            let page = doc
                .load_page(page_idx)
                .map_err(|e| ScanOcrError::Document(e.to_string()))?;
            let layout = page
                .text(None)
                .map_err(|e| ScanOcrError::Document(e.to_string()))?
                .layout();
            for line in &layout.lines {
                let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
                let mut i = 0usize;
                while i < chars.len() {
                    while i < chars.len() && chars[i].c.is_whitespace() {
                        i += 1;
                    }
                    let start = i;
                    while i < chars.len() && !chars[i].c.is_whitespace() {
                        i += 1;
                    }
                    if start < i {
                        let word: String = chars[start..i].iter().map(|c| c.c).collect();
                        let est_conf = estimate_word_confidence(&word);
                        if est_conf < thresh {
                            let mut rect = chars[start].quad.bounds();
                            for ch in &chars[start + 1..i] {
                                let b = ch.quad.bounds();
                                rect.x0 = rect.x0.min(b.x0);
                                rect.y0 = rect.y0.min(b.y0);
                                rect.x1 = rect.x1.max(b.x1);
                                rect.y1 = rect.y1.max(b.y1);
                            }
                            suspects.push(OcrSuspect {
                                id: next_id,
                                page: page_idx,
                                bbox: rect,
                                suggestion: suggest_ocr_cleanup(&word),
                                raw_word: word,
                                confidence: est_conf,
                                resolved: false,
                                accepted_text: None,
                            });
                            next_id += 1;
                        }
                    }
                }
            }
        }

        Ok(Self {
            mode,
            confidence_threshold: thresh,
            suspects,
        })
    }

    /// Returns all suspects whose confidence is strictly below `threshold`.
    #[must_use]
    pub fn filter_below(&self, threshold: f32) -> Vec<&OcrSuspect> {
        self.suspects
            .iter()
            .filter(|s| s.confidence < threshold)
            .collect()
    }

    /// Returns all suspects that have not yet been accepted or corrected.
    #[must_use]
    pub fn unresolved_suspects(&self) -> Vec<&OcrSuspect> {
        self.suspects.iter().filter(|s| !s.resolved).collect()
    }

    /// Accepts the raw recognized word for `suspect_id` as-is.
    pub fn accept_suspect(&mut self, suspect_id: usize) -> bool {
        if let Some(s) = self.suspects.iter_mut().find(|item| item.id == suspect_id) {
            s.resolved = true;
            s.accepted_text = Some(s.raw_word.clone());
            true
        } else {
            false
        }
    }

    /// Replaces `suspect_id` with `corrected` text and marks it resolved.
    pub fn correct_suspect(&mut self, suspect_id: usize, corrected: impl Into<String>) -> bool {
        if let Some(s) = self.suspects.iter_mut().find(|item| item.id == suspect_id) {
            s.resolved = true;
            s.accepted_text = Some(corrected.into());
            true
        } else {
            false
        }
    }

    /// Marks every unresolved suspect as accepted with its existing text.
    pub fn accept_all(&mut self) -> usize {
        let mut count = 0usize;
        for s in &mut self.suspects {
            if !s.resolved {
                s.resolved = true;
                s.accepted_text = Some(s.raw_word.clone());
                count += 1;
            }
        }
        count
    }

    /// Count of resolved suspects.
    #[must_use]
    pub fn resolved_count(&self) -> usize {
        self.suspects.iter().filter(|s| s.resolved).count()
    }

    /// Count of unresolved suspects.
    #[must_use]
    pub fn remaining_count(&self) -> usize {
        self.suspects.iter().filter(|s| !s.resolved).count()
    }

    /// Applies all user-corrected suspects (where `accepted_text != raw_word`) onto `pdf_path`
    /// and writes the corrected PDF to `out_path`. Returns the number of replacements applied.
    ///
    /// # Errors
    ///
    /// Returns [`ScanOcrError`] if reading, editing, or writing the PDF fails.
    pub fn apply_corrections_to_pdf(
        &self,
        pdf_path: impl AsRef<Path>,
        out_path: impl AsRef<Path>,
    ) -> Result<usize> {
        let edits: Vec<&OcrSuspect> = self
            .suspects
            .iter()
            .filter(|s| {
                s.resolved
                    && s.accepted_text
                        .as_deref()
                        .is_some_and(|txt| txt != s.raw_word)
            })
            .collect();

        if edits.is_empty() {
            fs::copy(pdf_path.as_ref(), out_path.as_ref())
                .map_err(|e| ScanOcrError::Io(e.to_string()))?;
            return Ok(0);
        }

        let mut current_in = pdf_path.as_ref().to_path_buf();
        let tmp_path = out_path.as_ref().with_extension("ocr_tmp.pdf");
        let mut applied = 0usize;

        for (idx, suspect) in edits.iter().enumerate() {
            let target_out = if idx + 1 == edits.len() {
                out_path.as_ref().to_path_buf()
            } else {
                tmp_path.clone()
            };
            let replacement = suspect
                .accepted_text
                .as_deref()
                .unwrap_or(&suspect.raw_word);
            let style = TextStyleOverride {
                box_rect: Some(suspect.bbox),
                allow_invalidate_signatures: true,
                ..Default::default()
            };
            apply_text_block_edit(
                &current_in,
                &target_out,
                suspect.page,
                &suspect.raw_word,
                replacement,
                Some(&style),
            )
            .map_err(|e| ScanOcrError::Ocr(e.to_string()))?;
            current_in = target_out;
            applied += 1;
        }
        let _ = fs::remove_file(&tmp_path);
        Ok(applied)
    }
}

/// Execution state for one PDF inside a [`BatchOcrJob`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BatchOcrStatus {
    /// Queued and not yet processed.
    Pending,
    /// Currently running OCR.
    Running,
    /// OCR completed cleanly.
    Completed {
        /// Number of pages recognized.
        pages_ocrd: usize,
        /// Total words recognized.
        word_count: usize,
    },
    /// Processing failed with an error message.
    Failed(String),
}

/// One queued file in a [`BatchOcrJob`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchOcrItem {
    /// Source PDF file path.
    pub input_path: PathBuf,
    /// Destination OCR'd PDF file path.
    pub output_path: PathBuf,
    /// Current processing status.
    pub status: BatchOcrStatus,
}

/// Summary returned after running a [`BatchOcrJob`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchOcrSummary {
    /// Total files queued.
    pub total: usize,
    /// Files completed without error.
    pub succeeded: usize,
    /// Files that failed.
    pub failed: usize,
    /// Sum of pages OCR'd across succeeded files.
    pub total_pages_ocrd: usize,
    /// Sum of recognized words across succeeded files.
    pub total_words: usize,
}

/// Multi-file batch OCR queue for processing folders or selected PDFs (Tool 16).
#[derive(Debug, Clone, PartialEq)]
pub struct BatchOcrJob {
    /// Searchable-image vs editable-text mode.
    pub mode: OcrMode,
    /// Primary OCR language code (e.g. `"eng"`).
    pub language: String,
    /// Rendering DPI for OCR input.
    pub dpi: u32,
    /// Ordered list of queued PDF items.
    pub items: Vec<BatchOcrItem>,
}

impl BatchOcrJob {
    /// Scans `input_dir` for `*.pdf` files (sorted by filename) and prepares output paths inside
    /// `output_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`ScanOcrError::Io`] if `input_dir` cannot be read.
    pub fn from_folder(
        input_dir: impl AsRef<Path>,
        output_dir: impl AsRef<Path>,
        mode: OcrMode,
        language: impl Into<String>,
    ) -> Result<Self> {
        let mut pdfs = Vec::new();
        for entry in
            fs::read_dir(input_dir.as_ref()).map_err(|e| ScanOcrError::Io(e.to_string()))?
        {
            let entry = entry.map_err(|e| ScanOcrError::Io(e.to_string()))?;
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                pdfs.push(path);
            }
        }
        pdfs.sort();
        Ok(Self::from_files(&pdfs, output_dir, mode, language))
    }

    /// Creates a batch OCR job from an explicit list of PDF paths.
    #[must_use]
    pub fn from_files(
        inputs: &[PathBuf],
        output_dir: impl AsRef<Path>,
        mode: OcrMode,
        language: impl Into<String>,
    ) -> Self {
        let out_dir = output_dir.as_ref();
        let items = inputs
            .iter()
            .map(|inp| {
                let stem = inp
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("document");
                BatchOcrItem {
                    input_path: inp.clone(),
                    output_path: out_dir.join(format!("{stem}_ocr.pdf")),
                    status: BatchOcrStatus::Pending,
                }
            })
            .collect();
        Self {
            mode,
            language: language.into(),
            dpi: 200,
            items,
        }
    }

    /// Executes the queue sequentially using the platform's [`AutoOcrEngine`].
    pub fn run_auto(&mut self) -> BatchOcrSummary {
        let engine = AutoOcrEngine::default();
        self.run_with_engine(&engine)
    }

    /// Executes the queue sequentially using [`AutoOcrEngine::with_discovered`] so custom or
    /// managed portable Tesseract installations are preferred automatically.
    pub fn run_discovered(
        &mut self,
        custom_tesseract: Option<&Path>,
        managed_dir: Option<&Path>,
    ) -> BatchOcrSummary {
        let engine = AutoOcrEngine::with_discovered(custom_tesseract, managed_dir);
        self.run_with_engine(&engine)
    }

    /// Executes the queue sequentially using a caller-provided [`OcrEngine`].
    pub fn run_with_engine(&mut self, engine: &dyn OcrEngine) -> BatchOcrSummary {
        let mut summary = BatchOcrSummary {
            total: self.items.len(),
            ..Default::default()
        };

        let config = OcrConfig {
            languages: vec![self.language.clone()],
            dpi: self.dpi.clamp(72, 400),
            existing_text: ExistingTextPolicy::ForceAllPages,
            ..Default::default()
        };

        for item in &mut self.items {
            item.status = BatchOcrStatus::Running;
            if let Some(parent) = item.output_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let input_bytes = match fs::read(&item.input_path) {
                Ok(b) => b,
                Err(e) => {
                    item.status = BatchOcrStatus::Failed(e.to_string());
                    summary.failed += 1;
                    continue;
                }
            };

            match ocr_pdf_bytes(&input_bytes, engine, &config) {
                Ok((out_bytes, report)) => {
                    let final_bytes = match self.mode {
                        OcrMode::SearchableImage => out_bytes,
                        OcrMode::EditableText => {
                            build_editable_text_pdf(&report).unwrap_or(out_bytes)
                        }
                    };
                    match fs::write(&item.output_path, final_bytes) {
                        Ok(()) => {
                            item.status = BatchOcrStatus::Completed {
                                pages_ocrd: report.pages_ocred,
                                word_count: report.total_words,
                            };
                            summary.succeeded += 1;
                            summary.total_pages_ocrd += report.pages_ocred;
                            summary.total_words += report.total_words;
                        }
                        Err(e) => {
                            item.status = BatchOcrStatus::Failed(e.to_string());
                            summary.failed += 1;
                        }
                    }
                }
                Err(e) => {
                    item.status = BatchOcrStatus::Failed(e.to_string());
                    summary.failed += 1;
                }
            }
        }

        summary
    }
}

fn build_editable_text_pdf(report: &crate::ocr::OcrDocumentReport) -> Option<Vec<u8>> {
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};
    use std::fmt::Write as _;

    let mut builder = PdfBuilder::new();
    builder.enable_standard_fonts();
    for page in &report.pages {
        let mut content = String::from("BT\n/F1 11 Tf\n14 TL\n54 740 Td\n");
        for line in wrap_plain_lines(&page.text, 84) {
            let esc = crate::pdf_obj::escape_pdf_literal(&line);
            let _ = writeln!(content, "({esc}) Tj T*");
        }
        content.push_str("ET\n");
        builder.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content,
            crop_box: None,
        });
    }
    builder.build().ok()
}

fn wrap_plain_lines(text: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut cur = String::new();
        for w in para.split_whitespace() {
            if cur.is_empty() {
                cur.push_str(w);
            } else if cur.len() + 1 + w.len() <= max_chars {
                cur.push(' ');
                cur.push_str(w);
            } else {
                out.push(cur);
                cur = w.to_owned();
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust raster image processing kernels
// ---------------------------------------------------------------------------

fn luma_u8(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8
}

fn detect_skew_angle_deg(rgba: &[u8], w: u32, h: u32) -> f32 {
    let max_dim = 220u32;
    let step = (w.max(h) / max_dim).max(1) as usize;
    let sw = (w as usize) / step;
    let sh = (h as usize) / step;
    if sw < 8 || sh < 8 {
        return 0.0;
    }

    let mut dark = Vec::with_capacity(sw * sh);
    let mut sum_luma = 0u64;
    for y in 0..sh {
        let sy = y * step;
        for x in 0..sw {
            let sx = x * step;
            let idx = (sy * (w as usize) + sx) * 4;
            let l = luma_u8(rgba[idx], rgba[idx + 1], rgba[idx + 2]);
            sum_luma += u64::from(l);
            dark.push(l);
        }
    }
    let mean = (sum_luma / (dark.len() as u64)).clamp(40, 220) as u8;
    let threshold = mean.saturating_sub(24);
    let mask: Vec<u8> = dark.iter().map(|&l| u8::from(l < threshold)).collect();
    let dark_count: usize = mask.iter().map(|&m| usize::from(m)).sum();
    if dark_count < 16 {
        return 0.0;
    }

    let score_angle = |deg: f32| -> f64 {
        let rad = deg.to_radians();
        let sin_a = rad.sin();
        let cos_a = rad.cos();
        let cx = sw as f32 * 0.5;
        let cy = sh as f32 * 0.5;
        let mut bins = vec![0u32; sh];
        for y in 0..sh {
            let dy = y as f32 - cy;
            for x in 0..sw {
                if mask[y * sw + x] != 0 {
                    let dx = x as f32 - cx;
                    let ry = (-dx * sin_a + dy * cos_a + cy).round() as isize;
                    if ry >= 0 && (ry as usize) < sh {
                        bins[ry as usize] += 1;
                    }
                }
            }
        }
        let n = bins.len() as f64;
        let mean_b = bins.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
        bins.iter()
            .map(|&v| {
                let d = f64::from(v) - mean_b;
                d * d
            })
            .sum::<f64>()
    };

    // Coarse search: -5.0..=5.0 deg in 0.5 deg increments.
    let mut best_angle = 0.0f32;
    let mut best_score = score_angle(0.0);
    for step_i in -10..=10 {
        let deg = step_i as f32 * 0.5;
        let s = score_angle(deg);
        if s > best_score {
            best_score = s;
            best_angle = deg;
        }
    }

    // Fine refinement: +/-0.4 deg in 0.1 deg increments.
    let coarse = best_angle;
    for sub in -4..=4 {
        let deg = coarse + sub as f32 * 0.1;
        let s = score_angle(deg);
        if s > best_score {
            best_score = s;
            best_angle = deg;
        }
    }
    best_angle
}

fn rotate_rgba_bilinear(rgba: &[u8], w: u32, h: u32, deg: f32) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let mut out = vec![255u8; wu * hu * 4];
    let rad = deg.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let cx = (wu as f32 - 1.0) * 0.5;
    let cy = (hu as f32 - 1.0) * 0.5;

    for y in 0..hu {
        let dy = y as f32 - cy;
        for x in 0..wu {
            let dx = x as f32 - cx;
            let sx = dx * cos_a + dy * sin_a + cx;
            let sy = -dx * sin_a + dy * cos_a + cy;
            let x0 = sx.floor() as isize;
            let y0 = sy.floor() as isize;
            if x0 < 0 || y0 < 0 || x0 + 1 >= wu as isize || y0 + 1 >= hu as isize {
                continue;
            }
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let x0u = x0 as usize;
            let y0u = y0 as usize;
            let i00 = (y0u * wu + x0u) * 4;
            let i10 = i00 + 4;
            let i01 = ((y0u + 1) * wu + x0u) * 4;
            let i11 = i01 + 4;
            let dst = (y * wu + x) * 4;

            for c in 0..3 {
                let top = f32::from(rgba[i00 + c]) * (1.0 - fx) + f32::from(rgba[i10 + c]) * fx;
                let bot = f32::from(rgba[i01 + c]) * (1.0 - fx) + f32::from(rgba[i11 + c]) * fx;
                let val = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0);
                out[dst + c] = val as u8;
            }
            out[dst + 3] = 255;
        }
    }
    out
}

fn median_3x3_rgba(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let mut out = rgba.to_vec();
    let mut win = [0u8; 9];

    for y in 1..hu - 1 {
        for x in 1..wu - 1 {
            let dst = (y * wu + x) * 4;
            for c in 0..3 {
                let mut k = 0;
                for dy in 0..3 {
                    let row = (y + dy - 1) * wu;
                    for dx in 0..3 {
                        win[k] = rgba[(row + (x + dx - 1)) * 4 + c];
                        k += 1;
                    }
                }
                win.sort_unstable();
                out[dst + c] = win[4];
            }
        }
    }
    out
}

fn remove_shadows_in_place(rgba: &mut [u8], w: u32, h: u32) {
    let wu = w as usize;
    let hu = h as usize;
    let radius = (wu.min(hu) / 16).clamp(4, 24);

    // Estimate local illumination on luminance using a two-pass separable box blur.
    let mut luma = vec![0u32; wu * hu];
    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        luma[i] = u32::from(luma_u8(px[0], px[1], px[2]));
    }

    let mut horiz = vec![0u32; wu * hu];
    for y in 0..hu {
        let row = &luma[y * wu..(y + 1) * wu];
        let mut prefix = vec![0u32; wu + 1];
        for x in 0..wu {
            prefix[x + 1] = prefix[x] + row[x];
        }
        for x in 0..wu {
            let lo = x.saturating_sub(radius);
            let hi = (x + radius + 1).min(wu);
            horiz[y * wu + x] = (prefix[hi] - prefix[lo]) / ((hi - lo) as u32);
        }
    }

    let mut bg = vec![255u32; wu * hu];
    let mut col_prefix = vec![0u32; hu + 1];
    for x in 0..wu {
        col_prefix[0] = 0;
        for y in 0..hu {
            col_prefix[y + 1] = col_prefix[y] + horiz[y * wu + x];
        }
        for y in 0..hu {
            let lo = y.saturating_sub(radius);
            let hi = (y + radius + 1).min(hu);
            bg[y * wu + x] = ((col_prefix[hi] - col_prefix[lo]) / ((hi - lo) as u32)).max(64);
        }
    }

    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let local_bg = bg[i];
        if local_bg < 245 {
            for ch in &mut px[..3] {
                let norm = (u32::from(*ch) * 255) / local_bg;
                *ch = norm.min(255) as u8;
            }
        }
    }
}

fn stretch_contrast_in_place(rgba: &mut [u8]) {
    let mut hist = [0u64; 256];
    let total = (rgba.len() / 4) as u64;
    if total == 0 {
        return;
    }
    for px in rgba.as_chunks::<4>().0 {
        hist[usize::from(luma_u8(px[0], px[1], px[2]))] += 1;
    }
    let lo_target = (total * 2) / 100;
    let hi_target = (total * 98) / 100;
    let mut acc = 0u64;
    let mut lo = 0u8;
    let mut hi = 255u8;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc <= lo_target {
            lo = val as u8;
        }
        if acc >= hi_target {
            hi = val as u8;
            break;
        }
    }
    if hi <= lo.saturating_add(12) {
        return;
    }
    let scale = 255.0 / f32::from(hi - lo);
    for px in rgba.as_chunks_mut::<4>().0 {
        for ch in &mut px[..3] {
            let v = (f32::from(ch.saturating_sub(lo)) * scale).clamp(0.0, 255.0);
            *ch = v.round() as u8;
        }
    }
}

fn whiten_background_in_place(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let l = luma_u8(r, g, b);
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        if l >= 218 && chroma <= 28 {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
        }
    }
}

fn auto_crop_rgba(rgba: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>, [u32; 4]) {
    let wu = w as usize;
    let hu = h as usize;
    let mut min_x = wu;
    let mut min_y = hu;
    let mut max_x = 0usize;
    let mut max_y = 0usize;

    for y in 0..hu {
        for x in 0..wu {
            let idx = (y * wu + x) * 4;
            let l = luma_u8(rgba[idx], rgba[idx + 1], rgba[idx + 2]);
            if l < 245 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if min_x > max_x || min_y > max_y {
        return (w, h, rgba.to_vec(), [0; 4]);
    }

    let pad = 4usize;
    let x0 = min_x.saturating_sub(pad);
    let y0 = min_y.saturating_sub(pad);
    let x1 = (max_x + 1 + pad).min(wu);
    let y1 = (max_y + 1 + pad).min(hu);
    let nw = x1 - x0;
    let nh = y1 - y0;
    if nw < 4 || nh < 4 || (nw == wu && nh == hu) {
        return (w, h, rgba.to_vec(), [0; 4]);
    }

    let mut out = Vec::with_capacity(nw * nh * 4);
    for y in y0..y1 {
        let start = (y * wu + x0) * 4;
        out.extend_from_slice(&rgba[start..start + nw * 4]);
    }
    let margins = [x0 as u32, y0 as u32, (wu - x1) as u32, (hu - y1) as u32];
    (nw as u32, nh as u32, out, margins)
}

fn pixmap_to_rgba(pix: &ecclesia_mupdf::Pixmap) -> Vec<u8> {
    let w = pix.width() as usize;
    let h = pix.height() as usize;
    let stride = pix.stride();
    let comp = pix.components();
    let samples = pix.samples();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &samples[y * stride..];
        for x in 0..w {
            let base = x * comp;
            match comp {
                4 => rgba.extend_from_slice(&row[base..base + 4]),
                3 => {
                    rgba.push(row[base]);
                    rgba.push(row[base + 1]);
                    rgba.push(row[base + 2]);
                    rgba.push(255);
                }
                1 => {
                    let g = row[base];
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                _ => rgba.extend_from_slice(&[255, 255, 255, 255]),
            }
        }
    }
    rgba
}

fn estimate_word_confidence(word: &str) -> f32 {
    if word.contains(char::REPLACEMENT_CHARACTER) {
        return 0.25;
    }
    let has_alpha = word.chars().any(char::is_alphabetic);
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    let weird_punct = word
        .chars()
        .filter(|c| {
            !c.is_alphanumeric() && !matches!(c, '-' | '\'' | '.' | ',' | ':' | ';' | '(' | ')')
        })
        .count();
    if has_alpha && has_digit && word.len() >= 3 {
        return 0.55;
    }
    if weird_punct > 0 && has_alpha {
        return 0.62;
    }
    0.96
}

fn suggest_ocr_cleanup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mostly_alpha = chars.iter().filter(|c| c.is_alphabetic()).count() * 2 >= chars.len();
    for &ch in &chars {
        if ch == char::REPLACEMENT_CHARACTER {
            continue;
        }
        if mostly_alpha {
            match ch {
                '0' => out.push('o'),
                '1' => out.push('l'),
                '|' => out.push('l'),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() { raw.to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::{DeterministicTestEngine, WordBox};
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ecclesia_scan_ocr_{}_{name}", std::process::id()))
    }

    #[test]
    fn enhances_rgba_with_despeckle_shadow_cleanup_and_crop() {
        let w = 64u32;
        let h = 64u32;
        // White page with slight shadow gradient, a centered dark horizontal bar, and 1 dust speckle.
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let bg = (210 + (x * 40 / w)) as u8;
                rgba[idx] = bg;
                rgba[idx + 1] = bg;
                rgba[idx + 2] = bg;
                rgba[idx + 3] = 255;
            }
        }
        // Horizontal ink band in the middle.
        for y in 26..34 {
            for x in 14..50 {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = 20;
                rgba[idx + 1] = 20;
                rgba[idx + 2] = 20;
            }
        }
        // Single-pixel dust speckle at (6, 6).
        let sp = ((6 * w + 6) * 4) as usize;
        rgba[sp] = 0;
        rgba[sp + 1] = 0;
        rgba[sp + 2] = 0;

        let out = enhance_scan_rgba(&rgba, w, h, &ScanEnhanceOptions::default());
        assert!(out.width < w && out.height < h, "expected auto-crop trim");
        assert!(out.cropped_margins_px[0] > 0);
        // Corner pixel in cropped buffer should be bright white paper.
        assert!(out.rgba[0] >= 240);
    }

    #[test]
    fn enhances_scanned_pdf_and_runs_suspect_review_and_batch_ocr() {
        let mut builder = PdfBuilder::new();
        builder.enable_standard_fonts();
        builder.add_page(PdfPageInput {
            width: 300.0,
            height: 200.0,
            content: "BT /F1 14 Tf 30 140 Td (H3llo Scanned) Tj ET".into(),
            crop_box: None,
        });
        let pdf = builder.build().expect("pdf");
        let in_dir = temp_path("batch_in");
        let out_dir = temp_path("batch_out");
        let _ = fs::create_dir_all(&in_dir);
        let _ = fs::create_dir_all(&out_dir);
        let in_pdf = in_dir.join("sample.pdf");
        let enh_pdf = out_dir.join("enhanced.pdf");
        fs::write(&in_pdf, &pdf).expect("write");

        let report = enhance_scanned_pdf(
            &in_pdf,
            &enh_pdf,
            &ScanEnhanceOptions {
                render_dpi: 72.0,
                ..Default::default()
            },
        )
        .expect("enhance pdf");
        assert_eq!(report.pages_processed, 1);
        assert!(report.output_bytes > 100);

        // Suspect reviewer from OCR page results.
        let ocr_page = OcrPageResult::from_words(
            0,
            600,
            800,
            vec![
                WordBox {
                    text: "He11o".into(),
                    left_px: 50.0,
                    top_px: 50.0,
                    right_px: 150.0,
                    bottom_px: 80.0,
                    confidence: 62.0,
                    baseline_px: None,
                },
                WordBox {
                    text: "World".into(),
                    left_px: 160.0,
                    top_px: 50.0,
                    right_px: 260.0,
                    bottom_px: 80.0,
                    confidence: 98.0,
                    baseline_px: None,
                },
            ],
            0.0,
            "test",
        );
        let mut session =
            OcrReviewSession::from_ocr_pages(&[ocr_page], OcrMode::SearchableImage, 0.85);
        assert_eq!(session.suspects.len(), 1);
        assert_eq!(session.suspects[0].suggestion, "Hello");
        assert!(session.correct_suspect(0, "Hello"));
        assert_eq!(session.remaining_count(), 0);

        // Batch OCR folder queue with deterministic engine.
        let engine = DeterministicTestEngine::with_text("Recognized Batch Text");
        let mut job = BatchOcrJob::from_folder(&in_dir, &out_dir, OcrMode::SearchableImage, "eng")
            .expect("from_folder");
        let summary = job.run_with_engine(&engine);
        assert_eq!(summary.total, 1);
        assert_eq!(summary.succeeded, 1);
        assert!(summary.total_words >= 3);

        let _ = fs::remove_dir_all(&in_dir);
        let _ = fs::remove_dir_all(&out_dir);
    }
}
