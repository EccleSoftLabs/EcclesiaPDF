//! Side-by-side pro PDF comparison engine and print-production CMYK/TAC output preview
//! (Tools 27 and 29).
//!
//! Extends baseline text/pixel diffing with filterable categories (text, images, annotations,
//! header/footer exclusion), synchronized change jump lists, diff heatmaps, and real-time
//! RGB-to-CMYK ink plate separation simulation with Total Area Coverage (TAC) hotspot detection.

use std::fmt::{self, Write as _};
use std::path::Path;

use ecclesia_mupdf::{Background, Document, Matrix};

use crate::compare::{WordDiffOp, diff_pixmaps, diff_words};

/// Error returned by pro PDF comparison or output separation preview operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum CompareProError {
    /// MuPDF could not open, render, or inspect a PDF document.
    Document(String),
    /// Requested page index was out of range.
    OutOfRange(String),
}

impl fmt::Display for CompareProError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(msg) => write!(f, "compare/preview document error: {msg}"),
            Self::OutOfRange(msg) => write!(f, "compare/preview out of range: {msg}"),
        }
    }
}

impl std::error::Error for CompareProError {}

/// Convenience result alias for pro comparison and output preview.
pub type Result<T> = std::result::Result<T, CompareProError>;

// ---------------------------------------------------------------------------
// Tool 27: Side-by-Side Pro PDF Compare Engine
// ---------------------------------------------------------------------------

/// Category and layout filters controlling [`compare_pdfs_pro`] (Tool 27).
#[derive(Debug, Clone, PartialEq)]
pub struct CompareFilter {
    /// Compare extracted word tokens across pages.
    pub text: bool,
    /// Compare embedded image counts and rendered visual pixels.
    pub images: bool,
    /// Compare PDF annotations/comments across pages.
    pub annotations: bool,
    /// When `false`, excludes top 10% and bottom 10% header/footer bands from text diffing.
    pub headers_footers: bool,
    /// Render resolution in DPI for visual pixel diffing (clamped `36.0..=200.0`).
    pub render_dpi: f32,
    /// Whether to retain per-page RGBA visual diff heatmaps in [`PageVisualDiff`].
    pub include_heatmap_rgba: bool,
}

impl Default for CompareFilter {
    fn default() -> Self {
        Self {
            text: true,
            images: true,
            annotations: true,
            headers_footers: true,
            render_dpi: 96.0,
            include_heatmap_rgba: true,
        }
    }
}

/// High-level classification for a detected difference between two PDFs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChangeCategory {
    /// Words added in the revised PDF.
    TextInserted,
    /// Words removed from the baseline PDF.
    TextDeleted,
    /// Words replaced between baseline and revised PDFs.
    TextReplaced,
    /// Rendered visual pixels changed on the page.
    VisualChanged,
    /// Embedded image count changed on the page.
    ImageCountChanged,
    /// Page annotations changed in count or text.
    AnnotationChanged,
    /// Page exists only in the revised PDF.
    PageAdded,
    /// Page exists only in the baseline PDF.
    PageRemoved,
}

impl ChangeCategory {
    /// Short display label for UI badges and HTML reports.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TextInserted => "Text Inserted",
            Self::TextDeleted => "Text Deleted",
            Self::TextReplaced => "Text Replaced",
            Self::VisualChanged => "Visual Change",
            Self::ImageCountChanged => "Image Change",
            Self::AnnotationChanged => "Annotation Change",
            Self::PageAdded => "Page Added",
            Self::PageRemoved => "Page Removed",
        }
    }
}

/// One grouped text diff chunk on a compared page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDiffChunk {
    /// Change kind (`TextInserted`, `TextDeleted`, or `TextReplaced`).
    pub kind: ChangeCategory,
    /// Baseline text snippet (empty for pure insertions).
    pub old_snippet: String,
    /// Revised text snippet (empty for pure deletions).
    pub new_snippet: String,
}

/// Synchronized jump-list entry pointing directly to a change on a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffJumpItem {
    /// Zero-based sequential jump index.
    pub id: usize,
    /// Zero-based page index.
    pub page: usize,
    /// Primary category of this jump item.
    pub category: ChangeCategory,
    /// Concise human-readable description.
    pub summary: String,
}

/// Per-page comparison metrics, text diff chunks, and optional visual diff heatmap.
#[derive(Debug, Clone, PartialEq)]
pub struct PageVisualDiff {
    /// Zero-based page index.
    pub page: usize,
    /// Rendered comparison width in pixels (`0` if not visually rendered).
    pub width: u32,
    /// Rendered comparison height in pixels (`0` if not visually rendered).
    pub height: u32,
    /// Count of pixels whose RGB delta exceeded threshold.
    pub changed_pixels: usize,
    /// Total compared pixels on the page.
    pub total_pixels: usize,
    /// Fraction of changed pixels (`0.0..=1.0`).
    pub diff_ratio: f32,
    /// Embedded image count on the baseline page.
    pub left_image_count: usize,
    /// Embedded image count on the revised page.
    pub right_image_count: usize,
    /// Grouped text diff chunks on this page.
    pub text_chunks: Vec<TextDiffChunk>,
    /// Distinct change categories observed on this page.
    pub categories: Vec<ChangeCategory>,
    /// Optional RGBA diff heatmap buffer highlighting visual changes.
    pub heatmap_rgba: Option<Vec<u8>>,
}

/// Complete multi-page comparison result returned by [`compare_pdfs_pro`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProCompareReport {
    /// Page count of the baseline (left) document.
    pub left_pages: usize,
    /// Page count of the revised (right) document.
    pub right_pages: usize,
    /// Total number of jump-list changes detected across the document.
    pub total_changes: usize,
    /// Per-page detailed diff metrics in page order.
    pub pages: Vec<PageVisualDiff>,
    /// Synchronized jump list across all detected differences.
    pub jump_list: Vec<DiffJumpItem>,
}

impl ProCompareReport {
    /// Renders this comparison report as a self-contained HTML summary document.
    #[must_use]
    pub fn export_html(&self) -> String {
        let mut html = String::from(
            "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
            body{font-family:sans-serif;max-width:60rem;margin:2rem auto;color:#1b1f24}\
            .badge{display:inline-block;padding:2px 8px;border-radius:10px;background:#e0f2fe;color:#0369a1;font-size:12px;margin-right:6px}\
            del{background:#fee2e2;color:#991b1b;text-decoration:line-through;padding:1px 3px}\
            ins{background:#dcfce7;color:#166534;text-decoration:none;padding:1px 3px}\
            section{border-top:1px solid #d0d7de;padding:1rem 0}\
            </style></head><body><h1>Side-by-Side PDF Comparison Report</h1>",
        );
        let _ = writeln!(
            html,
            "<p>Baseline pages: {} | Revised pages: {} | Total changes: {}</p>",
            self.left_pages, self.right_pages, self.total_changes
        );
        for page in &self.pages {
            if page.categories.is_empty() {
                continue;
            }
            let _ = writeln!(
                html,
                "<section><h2>Page {} (Visual diff: {:.2}%)</h2><div>",
                page.page + 1,
                page.diff_ratio * 100.0
            );
            for cat in &page.categories {
                let _ = write!(html, "<span class=\"badge\">{}</span>", cat.label());
            }
            html.push_str("</div>");
            for chunk in &page.text_chunks {
                html.push_str("<p>");
                if !chunk.old_snippet.is_empty() {
                    let _ = write!(html, "<del>{}</del> ", esc_html(&chunk.old_snippet));
                }
                if !chunk.new_snippet.is_empty() {
                    let _ = write!(html, "<ins>{}</ins>", esc_html(&chunk.new_snippet));
                }
                html.push_str("</p>");
            }
            html.push_str("</section>");
        }
        html.push_str("</body></html>");
        html
    }
}

/// Runs a filterable side-by-side text, image, visual pixel, and annotation comparison between
/// `left_path` (baseline) and `right_path` (revised).
///
/// # Errors
///
/// Returns [`CompareProError::Document`] if MuPDF cannot open or process either PDF.
pub fn compare_pdfs_pro(
    left_path: impl AsRef<Path>,
    right_path: impl AsRef<Path>,
    filter: &CompareFilter,
) -> Result<ProCompareReport> {
    let ldoc =
        Document::open(left_path.as_ref()).map_err(|e| CompareProError::Document(e.to_string()))?;
    let rdoc = Document::open(right_path.as_ref())
        .map_err(|e| CompareProError::Document(e.to_string()))?;

    let left_pages = ldoc
        .page_count()
        .map_err(|e| CompareProError::Document(e.to_string()))?;
    let right_pages = rdoc
        .page_count()
        .map_err(|e| CompareProError::Document(e.to_string()))?;
    let max_pages = left_pages.max(right_pages);

    let scale = (filter.render_dpi.clamp(36.0, 200.0)) / 72.0;
    let ctm = Matrix::scale(scale, scale);

    let mut pages = Vec::with_capacity(max_pages);
    let mut jump_list = Vec::new();

    for page_idx in 0..max_pages {
        if page_idx >= left_pages {
            jump_list.push(DiffJumpItem {
                id: jump_list.len(),
                page: page_idx,
                category: ChangeCategory::PageAdded,
                summary: format!("Page {} added in revised PDF", page_idx + 1),
            });
            pages.push(PageVisualDiff {
                page: page_idx,
                width: 0,
                height: 0,
                changed_pixels: 0,
                total_pixels: 0,
                diff_ratio: 1.0,
                left_image_count: 0,
                right_image_count: 0,
                text_chunks: Vec::new(),
                categories: vec![ChangeCategory::PageAdded],
                heatmap_rgba: None,
            });
            continue;
        }
        if page_idx >= right_pages {
            jump_list.push(DiffJumpItem {
                id: jump_list.len(),
                page: page_idx,
                category: ChangeCategory::PageRemoved,
                summary: format!("Page {} removed from baseline PDF", page_idx + 1),
            });
            pages.push(PageVisualDiff {
                page: page_idx,
                width: 0,
                height: 0,
                changed_pixels: 0,
                total_pixels: 0,
                diff_ratio: 1.0,
                left_image_count: 0,
                right_image_count: 0,
                text_chunks: Vec::new(),
                categories: vec![ChangeCategory::PageRemoved],
                heatmap_rgba: None,
            });
            continue;
        }

        let lpage = ldoc
            .load_page(page_idx)
            .map_err(|e| CompareProError::Document(e.to_string()))?;
        let rpage = rdoc
            .load_page(page_idx)
            .map_err(|e| CompareProError::Document(e.to_string()))?;

        let mut categories = Vec::new();
        let mut text_chunks = Vec::new();

        if filter.text {
            let ltxt = extract_filtered_text(&lpage, filter.headers_footers)?;
            let rtxt = extract_filtered_text(&rpage, filter.headers_footers)?;
            if ltxt != rtxt {
                let ops = diff_words(&ltxt, &rtxt);
                text_chunks = group_word_diff_chunks(&ops);
                for chunk in &text_chunks {
                    push_unique_cat(&mut categories, chunk.kind);
                    let summary = match chunk.kind {
                        ChangeCategory::TextInserted => {
                            format!("Inserted: \"{}\"", truncate_snippet(&chunk.new_snippet, 48))
                        }
                        ChangeCategory::TextDeleted => {
                            format!("Deleted: \"{}\"", truncate_snippet(&chunk.old_snippet, 48))
                        }
                        ChangeCategory::TextReplaced => format!(
                            "Changed \"{}\" -> \"{}\"",
                            truncate_snippet(&chunk.old_snippet, 28),
                            truncate_snippet(&chunk.new_snippet, 28)
                        ),
                        _ => chunk.kind.label().to_owned(),
                    };
                    jump_list.push(DiffJumpItem {
                        id: jump_list.len(),
                        page: page_idx,
                        category: chunk.kind,
                        summary,
                    });
                }
            }
        }

        let mut width = 0u32;
        let mut height = 0u32;
        let mut changed_pixels = 0usize;
        let mut total_pixels = 0usize;
        let mut diff_ratio = 0.0f32;
        let mut left_image_count = 0usize;
        let mut right_image_count = 0usize;
        let mut heatmap_rgba = None;

        if filter.images {
            left_image_count = lpage
                .display_list(None)
                .and_then(|dl| dl.images(None))
                .map_or(0, |v| v.len());
            right_image_count = rpage
                .display_list(None)
                .and_then(|dl| dl.images(None))
                .map_or(0, |v| v.len());
            if left_image_count != right_image_count {
                push_unique_cat(&mut categories, ChangeCategory::ImageCountChanged);
                jump_list.push(DiffJumpItem {
                    id: jump_list.len(),
                    page: page_idx,
                    category: ChangeCategory::ImageCountChanged,
                    summary: format!(
                        "Images changed from {left_image_count} to {right_image_count}"
                    ),
                });
            }

            let lpix = lpage
                .render(&ctm, Background::White)
                .map_err(|e| CompareProError::Document(e.to_string()))?;
            let rpix = rpage
                .render(&ctm, Background::White)
                .map_err(|e| CompareProError::Document(e.to_string()))?;
            let vd = diff_pixmaps(&lpix, &rpix, 12);
            width = vd.width;
            height = vd.height;
            changed_pixels = vd.changed_pixels;
            total_pixels = vd.total_pixels;
            diff_ratio = vd.diff_ratio;
            if changed_pixels > 0 {
                push_unique_cat(&mut categories, ChangeCategory::VisualChanged);
                if text_chunks.is_empty() {
                    jump_list.push(DiffJumpItem {
                        id: jump_list.len(),
                        page: page_idx,
                        category: ChangeCategory::VisualChanged,
                        summary: format!(
                            "Visual difference ({:.2}% pixels changed)",
                            diff_ratio * 100.0
                        ),
                    });
                }
            }
            if filter.include_heatmap_rgba {
                heatmap_rgba = Some(vd.overlay_rgba);
            }
        }

        if filter.annotations {
            let l_annots = lpage.annots().unwrap_or_default();
            let r_annots = rpage.annots().unwrap_or_default();
            let l_sig: Vec<String> = l_annots
                .iter()
                .map(|a| format!("{:?}:{}", a.kind().ok(), a.contents().unwrap_or_default()))
                .collect();
            let r_sig: Vec<String> = r_annots
                .iter()
                .map(|a| format!("{:?}:{}", a.kind().ok(), a.contents().unwrap_or_default()))
                .collect();
            if l_sig != r_sig {
                push_unique_cat(&mut categories, ChangeCategory::AnnotationChanged);
                jump_list.push(DiffJumpItem {
                    id: jump_list.len(),
                    page: page_idx,
                    category: ChangeCategory::AnnotationChanged,
                    summary: format!(
                        "Annotations changed ({} -> {})",
                        l_annots.len(),
                        r_annots.len()
                    ),
                });
            }
        }

        pages.push(PageVisualDiff {
            page: page_idx,
            width,
            height,
            changed_pixels,
            total_pixels,
            diff_ratio,
            left_image_count,
            right_image_count,
            text_chunks,
            categories,
            heatmap_rgba,
        });
    }

    let total_changes = jump_list.len();
    Ok(ProCompareReport {
        left_pages,
        right_pages,
        total_changes,
        pages,
        jump_list,
    })
}

// ---------------------------------------------------------------------------
// Tool 29: Print Production Output Preview (CMYK Separations + TAC Warning)
// ---------------------------------------------------------------------------

/// CMYK ink plate visibility and Total Area Coverage (TAC) alarm controls (Tool 29).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkPlateToggle {
    /// Show Cyan plate.
    pub c: bool,
    /// Show Magenta plate.
    pub m: bool,
    /// Show Yellow plate.
    pub y: bool,
    /// Show Key/Black plate.
    pub k: bool,
    /// Highlight pixels exceeding `tac_limit_pct` in bright green warning overlay.
    pub show_tac_warning: bool,
    /// Total Area Coverage warning threshold in percent (`0.0..=400.0`, default `300.0`).
    pub tac_limit_pct: f32,
}

impl Default for InkPlateToggle {
    fn default() -> Self {
        Self {
            c: true,
            m: true,
            y: true,
            k: true,
            show_tac_warning: false,
            tac_limit_pct: 300.0,
        }
    }
}

/// Output separation preview raster and ink-coverage diagnostics returned by
/// [`simulate_output_preview_rgba`].
#[derive(Debug, Clone, PartialEq)]
pub struct OutputPreviewResult {
    /// Preview width in pixels.
    pub width: u32,
    /// Preview height in pixels.
    pub height: u32,
    /// Simulated RGBA8 output buffer (`width * height * 4`).
    pub preview_rgba: Vec<u8>,
    /// Number of pixels whose total CMYK coverage exceeded `tac_limit_pct`.
    pub tac_hotspot_pixels: usize,
    /// Total pixels evaluated.
    pub total_pixels: usize,
    /// Peak Total Area Coverage percentage observed (`0.0..=400.0`).
    pub max_tac_pct: f32,
    /// Mean ink percentage `[C, M, Y, K]` across all pixels (`0.0..=100.0`).
    pub mean_ink_pct: [f32; 4],
}

/// Simulates CMYK ink plate separations and Total Area Coverage (TAC) warnings on an 8-bit RGBA
/// raster buffer using a fast pure-Rust RGB-to-CMYK transform with under-color removal.
#[must_use]
pub fn simulate_output_preview_rgba(
    rgba: &[u8],
    w: u32,
    h: u32,
    toggle: InkPlateToggle,
) -> OutputPreviewResult {
    let total_pixels = (w as usize).saturating_mul(h as usize);
    let expected = total_pixels.saturating_mul(4);
    if total_pixels == 0 || rgba.len() < expected {
        return OutputPreviewResult {
            width: w,
            height: h,
            preview_rgba: Vec::new(),
            tac_hotspot_pixels: 0,
            total_pixels: 0,
            max_tac_pct: 0.0,
            mean_ink_pct: [0.0; 4],
        };
    }

    let mut preview = Vec::with_capacity(expected);
    let mut tac_hotspot_pixels = 0usize;
    let mut max_tac_pct = 0.0f32;
    let mut ink_sums = [0.0f64; 4];
    let limit = toggle.tac_limit_pct.clamp(0.0, 400.0);

    for px in rgba[..expected].as_chunks::<4>().0 {
        let r = f32::from(px[0]) / 255.0;
        let g = f32::from(px[1]) / 255.0;
        let b = f32::from(px[2]) / 255.0;
        let a = px[3];

        // Subtractive CMY with realistic partial GCR (70% black generation) so rich blacks
        // exhibit realistic multi-plate TAC (> 280%) while pure grays balance cleanly.
        let c_raw = 1.0 - r;
        let m_raw = 1.0 - g;
        let y_raw = 1.0 - b;
        let min_cmy = c_raw.min(m_raw).min(y_raw);
        let k = min_cmy * 0.70;
        let denom = (1.0 - k).max(1e-5);
        let c = ((c_raw - k) / denom).clamp(0.0, 1.0);
        let m = ((m_raw - k) / denom).clamp(0.0, 1.0);
        let y = ((y_raw - k) / denom).clamp(0.0, 1.0);

        ink_sums[0] += f64::from(c);
        ink_sums[1] += f64::from(m);
        ink_sums[2] += f64::from(y);
        ink_sums[3] += f64::from(k);

        let tac_pct = (c + m + y + k) * 100.0;
        if tac_pct > max_tac_pct {
            max_tac_pct = tac_pct;
        }
        let is_hotspot = tac_pct > limit;
        if is_hotspot {
            tac_hotspot_pixels += 1;
        }

        if toggle.show_tac_warning && is_hotspot {
            // Vivid green TAC warning highlight (standard prepress output preview convention).
            preview.extend_from_slice(&[34, 211, 88, a]);
        } else {
            let ce = if toggle.c { c } else { 0.0 };
            let me = if toggle.m { m } else { 0.0 };
            let ye = if toggle.y { y } else { 0.0 };
            let ke = if toggle.k { k } else { 0.0 };
            let out_r = ((1.0 - ce) * (1.0 - ke) * 255.0).round().clamp(0.0, 255.0) as u8;
            let out_g = ((1.0 - me) * (1.0 - ke) * 255.0).round().clamp(0.0, 255.0) as u8;
            let out_b = ((1.0 - ye) * (1.0 - ke) * 255.0).round().clamp(0.0, 255.0) as u8;
            preview.extend_from_slice(&[out_r, out_g, out_b, a]);
        }
    }

    let inv = 100.0 / (total_pixels as f64);
    OutputPreviewResult {
        width: w,
        height: h,
        preview_rgba: preview,
        tac_hotspot_pixels,
        total_pixels,
        max_tac_pct,
        mean_ink_pct: [
            (ink_sums[0] * inv) as f32,
            (ink_sums[1] * inv) as f32,
            (ink_sums[2] * inv) as f32,
            (ink_sums[3] * inv) as f32,
        ],
    }
}

/// Renders `page` of `pdf_path` at `dpi` and runs [`simulate_output_preview_rgba`] with `toggle`.
///
/// # Errors
///
/// Returns [`CompareProError`] if MuPDF cannot open or render the page or `page` is out of range.
pub fn preview_pdf_page_separations(
    pdf_path: impl AsRef<Path>,
    page: usize,
    dpi: f32,
    toggle: InkPlateToggle,
) -> Result<OutputPreviewResult> {
    let doc =
        Document::open(pdf_path.as_ref()).map_err(|e| CompareProError::Document(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| CompareProError::Document(e.to_string()))?;
    if page >= count {
        return Err(CompareProError::OutOfRange(format!(
            "page {page} out of range (page count {count})"
        )));
    }
    let loaded = doc
        .load_page(page)
        .map_err(|e| CompareProError::Document(e.to_string()))?;
    let scale = dpi.clamp(36.0, 300.0) / 72.0;
    let pix = loaded
        .render(&Matrix::scale(scale, scale), Background::White)
        .map_err(|e| CompareProError::Document(e.to_string()))?;

    let w = pix.width();
    let h = pix.height();
    let stride = pix.stride();
    let comp = pix.components();
    let samples = pix.samples();
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in 0..(h as usize) {
        let row = &samples[y * stride..];
        for x in 0..(w as usize) {
            let base = x * comp;
            if comp >= 4 {
                rgba.extend_from_slice(&row[base..base + 4]);
            } else if comp == 3 {
                rgba.push(row[base]);
                rgba.push(row[base + 1]);
                rgba.push(row[base + 2]);
                rgba.push(255);
            } else {
                let g = row[base];
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
    }
    Ok(simulate_output_preview_rgba(&rgba, w, h, toggle))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn extract_filtered_text(
    page: &ecclesia_mupdf::Page<'_>,
    include_headers_footers: bool,
) -> Result<String> {
    let bounds = page
        .bounds()
        .map_err(|e| CompareProError::Document(e.to_string()))?;
    let layout = page
        .text(None)
        .map_err(|e| CompareProError::Document(e.to_string()))?
        .layout();

    let top_cut = bounds.y0 + bounds.height() * 0.10;
    let bot_cut = bounds.y0 + bounds.height() * 0.90;

    let mut out = String::new();
    for line in &layout.lines {
        if !include_headers_footers && (line.bbox.y1 < top_cut || line.bbox.y0 > bot_cut) {
            continue;
        }
        let chars = layout.chars.get(line.chars.clone()).unwrap_or(&[]);
        for ch in chars {
            out.push(ch.c);
        }
        out.push('\n');
    }
    Ok(out)
}

fn group_word_diff_chunks(ops: &[WordDiffOp]) -> Vec<TextDiffChunk> {
    let mut chunks = Vec::new();
    let mut del_buf: Vec<&str> = Vec::new();
    let mut ins_buf: Vec<&str> = Vec::new();

    let flush = |del: &mut Vec<&str>, ins: &mut Vec<&str>, out: &mut Vec<TextDiffChunk>| {
        if del.is_empty() && ins.is_empty() {
            return;
        }
        let kind = match (del.is_empty(), ins.is_empty()) {
            (false, false) => ChangeCategory::TextReplaced,
            (false, true) => ChangeCategory::TextDeleted,
            (true, false) => ChangeCategory::TextInserted,
            (true, true) => return,
        };
        out.push(TextDiffChunk {
            kind,
            old_snippet: del.join(" "),
            new_snippet: ins.join(" "),
        });
        del.clear();
        ins.clear();
    };

    for op in ops {
        match op {
            WordDiffOp::Equal(_) => flush(&mut del_buf, &mut ins_buf, &mut chunks),
            WordDiffOp::Delete(w) => del_buf.push(w.as_str()),
            WordDiffOp::Insert(w) => ins_buf.push(w.as_str()),
        }
    }
    flush(&mut del_buf, &mut ins_buf, &mut chunks);
    chunks
}

fn push_unique_cat(cats: &mut Vec<ChangeCategory>, cat: ChangeCategory) {
    if !cats.contains(&cat) {
        cats.push(cat);
    }
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};
    use std::fs;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ecclesia_compare_pro_{}_{name}",
            std::process::id()
        ))
    }

    #[test]
    fn compares_pdfs_with_header_footer_filter_and_jump_list() {
        let mut b1 = PdfBuilder::new();
        b1.enable_standard_fonts();
        b1.add_page(PdfPageInput {
            width: 400.0,
            height: 600.0,
            content: "\
                BT /F1 10 Tf 30 570 Td (Header Rev 1) Tj ET\n\
                BT /F1 12 Tf 30 320 Td (Body alpha beta gamma) Tj ET\n"
                .into(),
            crop_box: None,
        });
        let mut b2 = PdfBuilder::new();
        b2.enable_standard_fonts();
        b2.add_page(PdfPageInput {
            width: 400.0,
            height: 600.0,
            content: "\
                BT /F1 10 Tf 30 570 Td (Header Rev 2) Tj ET\n\
                BT /F1 12 Tf 30 320 Td (Body alpha delta gamma) Tj ET\n"
                .into(),
            crop_box: None,
        });

        let p1 = temp_path("left.pdf");
        let p2 = temp_path("right.pdf");
        fs::write(&p1, b1.build().expect("p1")).expect("w1");
        fs::write(&p2, b2.build().expect("p2")).expect("w2");

        let report = compare_pdfs_pro(&p1, &p2, &CompareFilter::default()).expect("compare");
        assert!(report.total_changes >= 2);
        assert!(report.pages[0].heatmap_rgba.is_some());
        assert!(
            report
                .export_html()
                .contains("Side-by-Side PDF Comparison Report")
        );

        // Excluding headers/footers should ignore the header rev difference.
        let body_only = compare_pdfs_pro(
            &p1,
            &p2,
            &CompareFilter {
                headers_footers: false,
                images: false,
                annotations: false,
                ..Default::default()
            },
        )
        .expect("body only");
        assert_eq!(body_only.pages[0].text_chunks.len(), 1);
        assert_eq!(body_only.pages[0].text_chunks[0].old_snippet, "beta");
        assert_eq!(body_only.pages[0].text_chunks[0].new_snippet, "delta");

        let _ = fs::remove_file(&p1);
        let _ = fs::remove_file(&p2);
    }

    #[test]
    fn simulates_cmyk_plates_and_detects_tac_hotspots() {
        // 2 pixels: pure rich black (0,0,0) and pure white (255,255,255).
        let rgba = [0, 0, 0, 255, 255, 255, 255, 255];
        let res = simulate_output_preview_rgba(
            &rgba,
            2,
            1,
            InkPlateToggle {
                show_tac_warning: true,
                tac_limit_pct: 250.0,
                ..Default::default()
            },
        );
        assert_eq!(res.tac_hotspot_pixels, 1);
        assert!(res.max_tac_pct > 250.0);
        // Pixel 0 should be highlighted in TAC warning green; pixel 1 stays white.
        assert_eq!(&res.preview_rgba[0..4], &[34, 211, 88, 255]);
        assert_eq!(&res.preview_rgba[4..8], &[255, 255, 255, 255]);

        // Turning off all plates yields white paper.
        let blank = simulate_output_preview_rgba(
            &rgba,
            2,
            1,
            InkPlateToggle {
                c: false,
                m: false,
                y: false,
                k: false,
                show_tac_warning: false,
                tac_limit_pct: 300.0,
            },
        );
        assert_eq!(&blank.preview_rgba[0..4], &[255, 255, 255, 255]);
    }
}
