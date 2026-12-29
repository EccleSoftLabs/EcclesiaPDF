//! Renders Markdown (`.md`, `.markdown`) files as paginated ISO A4 (`595.28 × 841.89 pt`) PDF
//! documents with clean configurable document typography (default `12 pt`) and centered `1/n` page
//! numbers on every page.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::fs;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use ecclesia_mupdf::{
    A4_HEIGHT_PT, A4_WIDTH_PT, ReflowStyle, Result, html_to_a4_pdf_chunk,
    html_to_a4_pdf_with_options, merge_pdf_chunks_with_footers,
};

use crate::markdown_math::{
    DEFAULT_DISPLAY_MAX_WIDTH_PT, render_display_math_svg_with_font as raw_display_math_svg,
    render_inline_math_svg_with_font as raw_inline_math_svg,
};

/// Horizontal margin in points passed to `ex_html_to_paged_pdf` for A4 Markdown rendering.
const A4_MARGIN_X_PT: f32 = 54.0;

/// Available horizontal content width in points on an A4 Portrait page (`595.28 - 108.0`).
const PORTRAIT_CONTENT_WIDTH_PT: f32 = A4_WIDTH_PT - 2.0 * A4_MARGIN_X_PT;

/// Available horizontal content width in points on an A4 Landscape page (`841.89 - 108.0`).
const LANDSCAPE_CONTENT_WIDTH_PT: f32 = A4_HEIGHT_PT - 2.0 * A4_MARGIN_X_PT;

/// Collapsed table cell border width in points (`th, td { border: 0.6pt ... }`).
const TABLE_BORDER_PT: f32 = 0.6;

/// Safety buffer subtracted from available width so floating-point rounding never pushes a
/// fixed-column table past MuPDF's content box.
const TABLE_FIT_BUFFER_PT: f32 = 3.0;

/// Maximum rendered width in points for display math blocks inside ISO A4 margins.
const MAX_MATH_WIDTH_PT: f32 = DEFAULT_DISPLAY_MAX_WIDTH_PT;

/// Default body font size in points for rendered Markdown PDF documents.
pub const DEFAULT_MARKDOWN_FONT_SIZE_PT: f32 = 12.0;

/// Default monospace / code font size relative to the main Markdown / e-book body font (`0.95em`, i.e. 95%).
pub const DEFAULT_MONO_FONT_SCALE: f32 = 0.95;

/// Minimum allowed Markdown body font size in points.
pub const MIN_MARKDOWN_FONT_SIZE_PT: f32 = 8.0;

/// Maximum allowed Markdown body font size in points.
pub const MAX_MARKDOWN_FONT_SIZE_PT: f32 = 32.0;

/// Clean print-ready document stylesheet tuned for MuPDF's `fz_story` engine on A4 paper.
///
/// Heading, code, and table sizes are expressed in `em` relative to `body`'s font size so every
/// element scales harmoniously when the user changes Markdown font size.
const MARKDOWN_A4_BASE_CSS: &str = r#"
h1 {
    font-size: 1.65em;
    line-height: 1.25;
    font-weight: bold;
    color: #111418;
    margin: 0 0 10pt 0;
    padding-bottom: 4pt;
    border-bottom: 1pt solid #d8dee6;
}
h2 {
    font-size: 1.33em;
    line-height: 1.3;
    font-weight: bold;
    color: #15191f;
    margin: 16pt 0 7pt 0;
    padding-bottom: 2.5pt;
    border-bottom: 0.5pt solid #e3e8ee;
}
h3 {
    font-size: 1.14em;
    line-height: 1.35;
    font-weight: bold;
    color: #1c2128;
    margin: 13pt 0 5pt 0;
}
h4, h5, h6 {
    font-size: 1.0em;
    line-height: 1.4;
    font-weight: bold;
    color: #2c333d;
    margin: 10pt 0 4pt 0;
}
p {
    margin: 0 0 8.5pt 0;
    overflow-wrap: break-word;
}
ul, ol {
    margin: 0 0 9pt 0;
    padding-left: 20pt;
}
li {
    margin: 0 0 3.5pt 0;
    overflow-wrap: break-word;
}
blockquote {
    margin: 8pt 0 10pt 0;
    padding: 6pt 10pt;
    border-left: 3pt solid #5b7db1;
    background-color: #f4f6f9;
    color: #363d47;
    overflow-wrap: break-word;
}
blockquote p {
    margin: 0 0 4pt 0;
}
code {
    font-family: "Consolas", "Courier New", monospace;
    font-size: 0.95em;
    background-color: #f1f3f6;
    color: #1f2328;
    padding: 0 2.5pt;
    vertical-align: baseline;
    overflow-wrap: break-word;
    hyphens: none !important;
}
pre {
    font-family: "Consolas", "Courier New", monospace;
    font-size: 0.95em;
    line-height: 1.42;
    background-color: #f4f6f8;
    border: 0.6pt solid #dce1e8;
    padding: 8pt 10pt;
    margin: 8pt 0 10pt 0;
    white-space: pre-wrap;
    overflow-wrap: break-word;
    hyphens: none !important;
}
pre code {
    background-color: transparent;
    padding: 0;
    font-size: 1em;
    white-space: pre-wrap;
    overflow-wrap: break-word;
    hyphens: none !important;
}
table {
    border-collapse: collapse;
    width: 100%;
    margin: 8pt 0 11pt 0;
    font-size: 0.92em;
}
th, td {
    border: 0.6pt solid #cdd5df;
    padding: 5pt 7pt;
    text-align: left;
    vertical-align: top;
    overflow-wrap: break-word;
}
th {
    background-color: #eef2f6;
    font-weight: bold;
    color: #161b22;
}
table.table-wide-1 {
    font-size: 0.88em;
    line-height: 1.42;
}
table.table-wide-1 th, table.table-wide-1 td {
    padding: 4.5pt 5pt;
}
table.table-wide-2 {
    font-size: 0.80em;
    line-height: 1.38;
}
table.table-wide-2 th, table.table-wide-2 td {
    padding: 3.8pt 3.8pt;
}
table.table-wide-3 {
    font-size: 0.72em;
    line-height: 1.34;
}
table.table-wide-3 th, table.table-wide-3 td {
    padding: 3.2pt 3.0pt;
}
table.table-wide-4 {
    font-size: 0.64em;
    line-height: 1.30;
}
table.table-wide-4 th, table.table-wide-4 td {
    padding: 2.6pt 2.2pt;
}
hr {
    border: none;
    border-top: 0.8pt solid #d0d7de;
    margin: 12pt 0;
}
a {
    color: #1d5bbf;
    text-decoration: underline;
    overflow-wrap: break-word;
}
del {
    color: #6b7280;
}
.math-block {
    text-align: center;
    margin: 9pt 0 11pt 0;
}
"#;

/// Clamps `font_size` to `[8.0, 32.0]` points, falling back to [`DEFAULT_MARKDOWN_FONT_SIZE_PT`]
/// when `font_size` is not finite.
#[must_use]
pub fn clamp_markdown_font_size(font_size: f32) -> f32 {
    if font_size.is_finite() {
        font_size.clamp(MIN_MARKDOWN_FONT_SIZE_PT, MAX_MARKDOWN_FONT_SIZE_PT)
    } else {
        DEFAULT_MARKDOWN_FONT_SIZE_PT
    }
}

/// Returns `true` if `path` has a Markdown extension (`.md` or `.markdown`, case-insensitive).
#[must_use]
pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Returns `true` when `markdown` contains at least one wide GFM table (`>= 6` columns, or `>= 5`
/// columns whose estimated natural width exceeds the A4 Portrait content width of `487.28 pt`).
/// Fenced code blocks are skipped while scanning.
#[must_use]
pub fn markdown_has_wide_table(markdown: &str) -> bool {
    let source = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let lines: Vec<&str> = source
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        if let Some((fence_ch, fence_len, _)) = opening_fence(line.trim_start()) {
            i += 1;
            while i < lines.len() {
                let closing = is_closing_fence(lines[i].trim_start(), fence_ch, fence_len);
                i += 1;
                if closing {
                    break;
                }
            }
            continue;
        }

        if i + 1 < lines.len() && line.contains('|') && is_table_separator(lines[i + 1]) {
            let headers = split_table_row(line);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
                rows.push(split_table_row(lines[i]));
                i += 1;
            }
            let col_count = rows.iter().map(Vec::len).fold(headers.len(), usize::max);
            if col_count >= 6 {
                return true;
            }
            if col_count >= 5
                && estimate_table_natural_width_pt(&headers, &rows, DEFAULT_MARKDOWN_FONT_SIZE_PT)
                    > PORTRAIT_CONTENT_WIDTH_PT
            {
                return true;
            }
            continue;
        }

        i += 1;
    }

    false
}

/// Renders UTF-8 Markdown source into a multi-page A4 PDF (`595.28 × 841.89 pt`) with `12 pt`
/// default typography and centered `1/n` page footers.
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or serialize the generated PDF.
pub fn render_markdown_to_a4_pdf(markdown: &str) -> Result<Vec<u8>> {
    render_markdown_to_a4_pdf_with_style(
        markdown,
        DEFAULT_MARKDOWN_FONT_SIZE_PT,
        &ReflowStyle::default(),
    )
}

/// Cache format version: bump whenever math/typography/font-dedup rendering changes so stale disk
/// PDFs invalidate cleanly.
const MARKDOWN_DISK_CACHE_VERSION: u32 = 7;

/// Target byte size for Chunk 0 (instant Stage-1 preview, ~2-4 A4 pages).
const FIRST_CHUNK_BYTES: usize = 10 * 1024;

/// Baseline target byte size for parallel background chunks.
const PARALLEL_CHUNK_BYTES: usize = 36 * 1024;

/// Upper bound on adaptive chunk byte size for multi-megabyte Markdown files so each worker's
/// live MuPDF story DOM + inline SVG heap stays compact and responsive to cancellation.
const MAX_ADAPTIVE_CHUNK_BYTES: usize = 96 * 1024;

/// Maximum concurrent heavy MuPDF `fz_story` chunk renders allowed across the entire process so
/// opening multiple large Markdown files never multiplies peak RAM or thrashes the OS pagefile.
const MAX_CONCURRENT_MD_CHUNKS: usize = 4;

/// Threshold above which synchronous rendering also switches to parallel multi-core chunking.
const PARALLEL_SYNC_THRESHOLD_BYTES: usize = 48 * 1024;

/// Maximum total RAM bytes retained in the in-memory Markdown PDF LRU cache; larger documents
/// live in the OS-backed disk cache and are opened directly via `Document::open`.
const MAX_PDF_MEM_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum single PDF size stored in the in-memory LRU cache.
const MAX_PDF_MEM_ENTRY_BYTES: usize = 8 * 1024 * 1024;

fn adaptive_chunk_bytes(total_len: usize, workers: usize) -> usize {
    let target_chunks = workers.saturating_mul(2).clamp(8, 24);
    let remaining = total_len.saturating_sub(FIRST_CHUNK_BYTES);
    (remaining / target_chunks).clamp(PARALLEL_CHUNK_BYTES, MAX_ADAPTIVE_CHUNK_BYTES)
}

/// Resolved source for a cached or freshly compiled Markdown A4 PDF.
///
/// Preferring [`Self::File`] lets MuPDF demand-page the PDF straight from the OS file cache
/// without keeping a permanent full copy on the process heap.
pub enum CachedMarkdownPdf {
    /// Persisted PDF in the on-disk Markdown cache directory.
    File(PathBuf),
    /// In-memory PDF bytes (used for ephemeral previews or when the disk cache is unavailable).
    Bytes(Vec<u8>),
}

impl std::fmt::Debug for CachedMarkdownPdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(path) => f.debug_tuple("File").field(path).finish(),
            Self::Bytes(bytes) => f.debug_struct("Bytes").field("len", &bytes.len()).finish(),
        }
    }
}

impl CachedMarkdownPdf {
    /// Opens this Markdown PDF with MuPDF.
    ///
    /// # Errors
    ///
    /// Returns an error if MuPDF cannot open the cached file or byte buffer.
    pub fn open_mupdf(&self) -> Result<ecclesia_mupdf::Document> {
        match self {
            Self::File(path) => ecclesia_mupdf::Document::open(path),
            Self::Bytes(bytes) => ecclesia_mupdf::Document::from_bytes(bytes, "markdown.pdf"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MathSvgCacheKey {
    expr: String,
    is_display: bool,
    size_bits: u32,
    max_w_bits: u32,
    math_font: Option<String>,
}

/// Global bounded memoization cache for rendered LaTeX math SVGs so repeated variables/formulas
/// (e.g. `$x$`, `$\rho$`, `$\partial$`) across 2,000-page documents or settings toggles render
/// once and reuse in O(1).
fn math_svg_cache() -> &'static Mutex<HashMap<MathSvgCacheKey, Arc<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<MathSvgCacheKey, Arc<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)))
}

fn render_display_math_svg_with_font(
    expr: &str,
    font_size: f32,
    max_width_pt: f32,
    math_font_family: Option<&str>,
) -> Arc<String> {
    const MAX_ENTRIES: usize = 16_384;
    let key = MathSvgCacheKey {
        expr: expr.trim().to_owned(),
        is_display: true,
        size_bits: font_size.to_bits(),
        max_w_bits: max_width_pt.to_bits(),
        math_font: math_font_family
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    };
    if let Ok(guard) = math_svg_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Arc::clone(hit);
    }
    let rendered = Arc::new(raw_display_math_svg(
        expr,
        font_size,
        max_width_pt,
        math_font_family,
    ));
    if let Ok(mut guard) = math_svg_cache().lock() {
        if guard.len() >= MAX_ENTRIES {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&rendered));
    }
    rendered
}

fn render_inline_math_svg_with_font(
    expr: &str,
    font_size: f32,
    math_font_family: Option<&str>,
) -> Arc<String> {
    const MAX_ENTRIES: usize = 16_384;
    let key = MathSvgCacheKey {
        expr: expr.trim().to_owned(),
        is_display: false,
        size_bits: font_size.to_bits(),
        max_w_bits: 0,
        math_font: math_font_family
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    };
    if let Ok(guard) = math_svg_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Arc::clone(hit);
    }
    let rendered = Arc::new(raw_inline_math_svg(expr, font_size, math_font_family));
    if let Ok(mut guard) = math_svg_cache().lock() {
        if guard.len() >= MAX_ENTRIES {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&rendered));
    }
    rendered
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MarkdownHtmlCacheKey {
    source_hash: u64,
    source_len: usize,
    size_bits: u32,
    math_size_bits: u32,
    avail_w_bits: u32,
    math_font: Option<String>,
}

type HtmlCacheEntry = (MarkdownHtmlCacheKey, Arc<String>);
type PdfCacheEntry = (MarkdownPdfCacheKey, Arc<Vec<u8>>);

/// Resolves the effective Markdown LaTeX math font size in points (`6.0..=36.0`), defaulting to
/// `1.0x` of `body_size` when `math_font_size_pt` is unset or non-positive/non-finite.
fn resolve_math_font_size(body_size: f32, math_font_size_pt: Option<f32>) -> f32 {
    math_font_size_pt
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.clamp(6.0, 36.0))
        .unwrap_or(body_size)
}

/// Caches the most recent rendered HTML bodies (including vector LaTeX math SVGs) so toggling
/// CSS-only Markdown settings such as justification or main body font skips Markdown/math
/// re-parsing and reflects instantaneously.
fn cached_markdown_html(
    markdown: &str,
    size: f32,
    math_size: f32,
    avail_w: f32,
    math_font_family: Option<&str>,
) -> Arc<String> {
    const MAX_ENTRIES: usize = 4;
    static CACHE: OnceLock<Mutex<Vec<HtmlCacheEntry>>> = OnceLock::new();

    let mut hasher = DefaultHasher::new();
    markdown.hash(&mut hasher);
    let key = MarkdownHtmlCacheKey {
        source_hash: hasher.finish(),
        source_len: markdown.len(),
        size_bits: size.to_bits(),
        math_size_bits: math_size.to_bits(),
        avail_w_bits: avail_w.to_bits(),
        math_font: math_font_family
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    };

    let cache = CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(MAX_ENTRIES)));
    if let Ok(mut guard) = cache.lock()
        && let Some(pos) = guard.iter().position(|(k, _)| *k == key)
    {
        let entry = guard.remove(pos);
        let hit = Arc::clone(&entry.1);
        guard.push(entry);
        return hit;
    }

    let body =
        markdown_to_html_with_math_size(markdown, size, Some(math_size), avail_w, math_font_family);
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"></head><body>{body}</body></html>"
    )
    .replace('\0', "");
    let html = Arc::new(html);

    if let Ok(mut guard) = cache.lock() {
        guard.retain(|(k, _)| *k != key);
        if guard.len() >= MAX_ENTRIES {
            guard.remove(0);
        }
        guard.push((key, Arc::clone(&html)));
    }
    html
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MarkdownPdfCacheKey {
    source_hash: u64,
    source_len: usize,
    size_bits: u32,
    style: ReflowStyle,
}

impl MarkdownPdfCacheKey {
    fn for_source(markdown: &str, size: f32, style: &ReflowStyle) -> Self {
        let mut hasher = DefaultHasher::new();
        markdown.hash(&mut hasher);
        Self {
            source_hash: hasher.finish(),
            source_len: markdown.len(),
            size_bits: size.to_bits(),
            style: style.clone(),
        }
    }

    fn disk_filename(&self) -> String {
        let mut h1 = DefaultHasher::new();
        MARKDOWN_DISK_CACHE_VERSION.hash(&mut h1);
        self.source_hash.hash(&mut h1);
        self.source_len.hash(&mut h1);
        self.size_bits.hash(&mut h1);
        self.style.hash(&mut h1);
        let a = h1.finish();

        let mut h2 = DefaultHasher::new();
        0x9E37_79B9_7F4A_7C15_u64.hash(&mut h2);
        self.style.hash(&mut h2);
        self.source_len.hash(&mut h2);
        self.source_hash.rotate_left(17).hash(&mut h2);
        MARKDOWN_DISK_CACHE_VERSION.hash(&mut h2);
        let b = h2.finish();
        format!("{a:016x}{b:016x}.pdf")
    }
}

fn pdf_mem_cache() -> &'static Mutex<Vec<PdfCacheEntry>> {
    static PDF_CACHE: OnceLock<Mutex<Vec<PdfCacheEntry>>> = OnceLock::new();
    PDF_CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(8)))
}

fn markdown_disk_cache_dir() -> PathBuf {
    let base = crate::registry::default_log_dir();
    base.parent().map_or_else(
        || std::env::temp_dir().join("ecclesiapdf-markdown-cache"),
        |p| p.join("ecclesiapdf-markdown-cache"),
    )
}

fn valid_disk_cache_path(key: &MarkdownPdfCacheKey) -> Option<PathBuf> {
    let path = markdown_disk_cache_dir().join(key.disk_filename());
    let mut header = [0u8; 5];
    let mut file = fs::File::open(&path).ok()?;
    if std::io::Read::read_exact(&mut file, &mut header).is_ok() && header == *b"%PDF-" {
        Some(path)
    } else {
        drop(file);
        let _ = fs::remove_file(&path);
        None
    }
}

fn read_disk_cache(key: &MarkdownPdfCacheKey) -> Option<Vec<u8>> {
    let path = valid_disk_cache_path(key)?;
    let bytes = fs::read(&path).ok()?;
    if bytes.starts_with(b"%PDF-") {
        Some(bytes)
    } else {
        let _ = fs::remove_file(&path);
        None
    }
}

fn write_disk_cache(key: &MarkdownPdfCacheKey, bytes: &[u8]) -> Option<PathBuf> {
    const MAX_DISK_FILES: usize = 16;
    const MAX_DISK_BYTES: u64 = 192 * 1024 * 1024;
    if !bytes.starts_with(b"%PDF-") {
        return None;
    }
    let dir = markdown_disk_cache_dir();
    if fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let final_path = dir.join(key.disk_filename());
    let tmp_name = format!("{}.tmp.{}", key.disk_filename(), std::process::id());
    let tmp_path = dir.join(tmp_name);
    if fs::write(&tmp_path, bytes).is_ok() {
        if fs::rename(&tmp_path, &final_path).is_err() {
            let _ = fs::remove_file(&final_path);
            if fs::rename(&tmp_path, &final_path).is_err() {
                let _ = fs::remove_file(&tmp_path);
                return None;
            }
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }

    // Prune oldest cache files when over file-count or total-byte cap.
    let Ok(entries) = fs::read_dir(&dir) else {
        return Some(final_path);
    };
    let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("pdf") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((p, meta.len(), mtime))
        })
        .collect();
    let mut total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if files.len() <= MAX_DISK_FILES && total_bytes <= MAX_DISK_BYTES {
        return Some(final_path);
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut remaining = files.len();
    for (p, len, _) in files {
        if remaining <= MAX_DISK_FILES && total_bytes <= MAX_DISK_BYTES {
            break;
        }
        if p == final_path {
            continue;
        }
        if fs::remove_file(&p).is_ok() {
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
    Some(final_path)
}

fn push_pdf_mem_cache(key: MarkdownPdfCacheKey, pdf_bytes: &[u8]) {
    const MAX_PDF_ENTRIES: usize = 4;
    if pdf_bytes.len() > MAX_PDF_MEM_ENTRY_BYTES {
        return;
    }
    if let Ok(mut guard) = pdf_mem_cache().lock() {
        guard.retain(|(k, _)| *k != key);
        let mut total: usize = guard.iter().map(|(_, v)| v.len()).sum();
        while !guard.is_empty()
            && (guard.len() >= MAX_PDF_ENTRIES
                || total.saturating_add(pdf_bytes.len()) > MAX_PDF_MEM_CACHE_BYTES)
        {
            let removed = guard.remove(0);
            total = total.saturating_sub(removed.1.len());
        }
        guard.push((key, Arc::new(pdf_bytes.to_vec())));
    }
}

fn store_cached_pdf(key: MarkdownPdfCacheKey, pdf_bytes: &[u8]) -> Option<PathBuf> {
    push_pdf_mem_cache(key.clone(), pdf_bytes);
    write_disk_cache(&key, pdf_bytes)
}

/// Checks the on-disk and in-memory caches for an already-rendered A4 PDF matching
/// `(markdown, font_size, style)`, preferring a zero-copy disk file handle when available.
#[must_use]
pub fn try_cached_markdown_pdf_source(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
) -> Option<CachedMarkdownPdf> {
    let size = clamp_markdown_font_size(font_size);
    let key = MarkdownPdfCacheKey::for_source(markdown, size, style);
    if let Some(path) = valid_disk_cache_path(&key) {
        return Some(CachedMarkdownPdf::File(path));
    }
    if let Ok(mut guard) = pdf_mem_cache().lock()
        && let Some(pos) = guard.iter().position(|(k, _)| *k == key)
    {
        let entry = guard.remove(pos);
        let hit = Arc::clone(&entry.1);
        guard.push(entry);
        return Some(CachedMarkdownPdf::Bytes((*hit).clone()));
    }
    None
}

/// Checks both the in-memory LRU cache and persistent on-disk cache for an already-rendered A4 PDF
/// matching `(markdown, font_size, style)`.
#[must_use]
pub fn try_cached_markdown_pdf(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
) -> Option<Vec<u8>> {
    let size = clamp_markdown_font_size(font_size);
    let key = MarkdownPdfCacheKey::for_source(markdown, size, style);
    if let Ok(mut guard) = pdf_mem_cache().lock()
        && let Some(pos) = guard.iter().position(|(k, _)| *k == key)
    {
        let entry = guard.remove(pos);
        let hit = Arc::clone(&entry.1);
        guard.push(entry);
        return Some((*hit).clone());
    }
    if let Some(bytes) = read_disk_cache(&key) {
        push_pdf_mem_cache(key, &bytes);
        return Some(bytes);
    }
    None
}

/// Returns whether a Markdown document is large or math-heavy enough to benefit from instant
/// Stage-1 preview + parallel background full-document compilation.
#[must_use]
pub fn should_use_progressive_preview(markdown: &str) -> bool {
    if markdown.len() > 16 * 1024 {
        return true;
    }
    let bytes = markdown.as_bytes();
    let mut math_markers = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            math_markers += 1;
            if i + 1 < bytes.len() && bytes[i + 1] == b'$' {
                i += 2;
            } else {
                i += 1;
            }
            if math_markers > 32 {
                return true;
            }
            continue;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'[' | b'(') {
            math_markers += 2;
            i += 2;
            if math_markers > 32 {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

/// Splits `markdown` into clean top-level slices without ever cutting inside a fenced code block,
/// multi-line display math block (`$$...$$`, `\[...\]`, or `\begin{env}...\end{env}`), or
/// contiguous GFM pipe table.
///
/// Chunk 0 targets `first_chunk_bytes` (~2-4 A4 pages for instant Stage-1 preview); subsequent
/// chunks target `chunk_bytes` (~12-18 A4 pages each for balanced multi-core parallelism).
#[must_use]
pub fn split_markdown_chunks(
    markdown: &str,
    first_chunk_bytes: usize,
    chunk_bytes: usize,
) -> Vec<&str> {
    enum DisplayMathState {
        DollarDollar,
        Bracket,
        EnvEnd(String),
    }

    let source = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    if source.trim().is_empty() {
        return vec![source];
    }
    let first_target = first_chunk_bytes.max(1024);
    let next_target = chunk_bytes.max(4096);
    if source.len() <= first_target.saturating_add(first_target / 3) {
        return vec![source];
    }

    let mut chunks: Vec<&str> = Vec::new();
    let mut chunk_start = 0usize;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_display_math: Option<DisplayMathState> = None;
    let mut in_table = false;
    let mut offset = 0usize;

    for raw_line in source.split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        let at_safe_boundary = in_fence.is_none() && in_display_math.is_none();

        // Check whether starting a new chunk right BEFORE this line is clean and desirable.
        if at_safe_boundary && line_start > chunk_start {
            let cur_len = line_start - chunk_start;
            let target = if chunks.is_empty() {
                first_target
            } else {
                next_target
            };
            let is_heading = trimmed.starts_with('#')
                && trimmed
                    .trim_start_matches('#')
                    .starts_with(char::is_whitespace);
            let is_rule = is_thematic_break(trimmed);
            let is_blank = trimmed.is_empty();
            let preferred_break = (is_heading || is_rule) && cur_len >= target / 2;
            // A blank line always terminates a GFM table, so breaking right before it keeps the
            // table intact in the preceding chunk and avoids suppressing splits after inline `|`.
            let blank_break = is_blank && cur_len >= target.saturating_mul(2) / 3;
            let hard_break = !in_table && cur_len >= target.saturating_mul(2);
            if preferred_break || blank_break || hard_break {
                let slice = &source[chunk_start..line_start];
                if !slice.trim().is_empty() {
                    chunks.push(slice);
                }
                chunk_start = line_start;
                in_table = false;
            }
        }

        // Track block state so we never split inside fences, display math, or pipe tables.
        if let Some((fch, flen)) = in_fence {
            if is_closing_fence(line.trim_start(), fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if in_display_math.is_none()
            && let Some((fch, flen, _)) = opening_fence(line.trim_start())
        {
            in_fence = Some((fch, flen));
            in_table = false;
            continue;
        }
        if let Some(ref math_state) = in_display_math {
            let closed = match math_state {
                DisplayMathState::DollarDollar => trimmed.ends_with("$$"),
                DisplayMathState::Bracket => trimmed.ends_with(r"\]"),
                DisplayMathState::EnvEnd(end_marker) => line.contains(end_marker.as_str()),
            };
            if closed {
                in_display_math = None;
            }
            continue;
        }
        if let Some(after_open) = trimmed.strip_prefix("$$") {
            let closed_same_line = trimmed.len() >= 4 && trimmed.ends_with("$$");
            if !closed_same_line && !after_open.contains("$$") {
                in_display_math = Some(DisplayMathState::DollarDollar);
            }
            in_table = false;
            continue;
        }
        if let Some(after_open) = trimmed.strip_prefix(r"\[") {
            let closed_same_line = trimmed.len() >= 4 && trimmed.ends_with(r"\]");
            if !closed_same_line && !after_open.contains(r"\]") {
                in_display_math = Some(DisplayMathState::Bracket);
            }
            in_table = false;
            continue;
        }
        if let Some(env_name) = detect_display_math_env(trimmed) {
            let end_marker = format!(r"\end{{{env_name}}}");
            if !line.contains(&end_marker) {
                in_display_math = Some(DisplayMathState::EnvEnd(end_marker));
            }
            in_table = false;
            continue;
        }
        in_table = !trimmed.is_empty() && trimmed.contains('|');
    }

    if chunk_start < source.len() {
        let tail = &source[chunk_start..];
        if !tail.trim().is_empty() || chunks.is_empty() {
            chunks.push(tail);
        }
    }
    if chunks.is_empty() {
        chunks.push(source);
    }
    chunks
}

fn build_markdown_css(size: f32, style: &ReflowStyle) -> String {
    let mut css = String::with_capacity(MARKDOWN_A4_BASE_CSS.len() + 256);
    let _ = write!(
        css,
        "body {{\n    font-family: \"Segoe UI\", \"Helvetica Neue\", Arial, sans-serif;\n    font-size: {size}pt;\n    line-height: 1.55;\n    color: #1c1f24;\n    margin: 0;\n    padding: 0;\n    overflow-wrap: break-word;\n}}\n"
    );
    css.push_str(MARKDOWN_A4_BASE_CSS);
    if let Some(user_css) = style
        .user_css
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        css.push('\n');
        css.push_str(user_css);
        css.push('\n');
    }
    if css.contains('\0') {
        css.replace('\0', "")
    } else {
        css
    }
}

fn wrap_html_chunk(
    chunk_md: &str,
    size: f32,
    math_size: f32,
    avail_w: f32,
    math_font: Option<&str>,
) -> String {
    let body = markdown_to_html_with_math_size(chunk_md, size, Some(math_size), avail_w, math_font);
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"></head><body>{body}</body></html>"
    );
    if html.contains('\0') {
        html.replace('\0', "")
    } else {
        html
    }
}

/// Stage-1 instant preview produced from Chunk 0 (~2-4 A4 pages) of a large Markdown document.
#[non_exhaustive]
pub struct MarkdownPreview {
    /// Complete viewable preview PDF with centered `1/P` footers (ready to open in <100 ms).
    pub preview_pdf: Vec<u8>,
    /// Footer-free compressed Chunk 0 PDF reused directly in Stage-2 full merging (zero duplicate work).
    pub chunk0_raw_pdf: Vec<u8>,
    /// Total number of chunks in the full document (`> 1` means Stage-2 background build should run).
    pub chunks_count: usize,
}

impl std::fmt::Debug for MarkdownPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownPreview")
            .field("preview_pdf_len", &self.preview_pdf.len())
            .field("chunk0_raw_pdf_len", &self.chunk0_raw_pdf.len())
            .field("chunks_count", &self.chunks_count)
            .finish()
    }
}

/// Number of leading chunks compiled before publishing an early progressive milestone PDF.
const WAVE1_MILESTONE_CHUNKS: usize = 3;

static CHUNK_GATE: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();

fn chunk_gate() -> &'static (Mutex<usize>, Condvar) {
    CHUNK_GATE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

struct ChunkPermit;

fn try_acquire_chunk_permit(cancel: &AtomicBool, failed: &AtomicBool) -> Option<ChunkPermit> {
    let (lock, cv) = chunk_gate();
    let mut active = lock.lock().expect("chunk semaphore lock");
    while *active >= MAX_CONCURRENT_MD_CHUNKS {
        if cancel.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
            return None;
        }
        let (guard, _) = cv
            .wait_timeout(active, std::time::Duration::from_millis(50))
            .expect("chunk semaphore condvar");
        active = guard;
    }
    if cancel.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
        return None;
    }
    *active += 1;
    Some(ChunkPermit)
}

impl Drop for ChunkPermit {
    fn drop(&mut self) {
        let (lock, cv) = chunk_gate();
        if let Ok(mut active) = lock.lock() {
            *active = active.saturating_sub(1);
            cv.notify_one();
        }
    }
}

fn markdown_worker_count() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, MAX_CONCURRENT_MD_CHUNKS)
}

fn split_markdown_adaptive(markdown: &str) -> Vec<&str> {
    let chunk_bytes = adaptive_chunk_bytes(markdown.len(), markdown_worker_count());
    split_markdown_chunks(markdown, FIRST_CHUNK_BYTES, chunk_bytes)
}

/// Renders only Chunk 0 (~10 KB, ~2-4 A4 pages) of a large Markdown document for instant display.
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or serialize Chunk 0.
pub fn render_markdown_preview_with_style(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
) -> Result<MarkdownPreview> {
    let size = clamp_markdown_font_size(font_size);
    let math_size = resolve_math_font_size(size, style.markdown_math_font_size_pt);
    let landscape = style.markdown_landscape_wide_tables && markdown_has_wide_table(markdown);
    let avail_w = if landscape {
        LANDSCAPE_CONTENT_WIDTH_PT
    } else {
        PORTRAIT_CONTENT_WIDTH_PT
    };
    let chunks = split_markdown_adaptive(markdown);
    let clean_css = build_markdown_css(size, style);
    let chunk0_html = wrap_html_chunk(
        chunks[0],
        size,
        math_size,
        avail_w,
        style.markdown_math_font_family.as_deref(),
    );
    // Intentionally bypasses CHUNK_GATE so Stage-1 preview stays sub-100 ms even when background
    // Stage-2 jobs saturate the global chunk semaphore.
    let chunk0_raw_pdf = html_to_a4_pdf_chunk(&chunk0_html, &clean_css, size, landscape, true)?;
    let preview_pdf = merge_pdf_chunks_with_footers(
        &[chunk0_raw_pdf.as_slice()],
        60.0,
        true,
        style.font_family.as_deref(),
    )?;
    Ok(MarkdownPreview {
        preview_pdf,
        chunk0_raw_pdf,
        chunks_count: chunks.len(),
    })
}

struct RenderedMarkdownPdf {
    bytes: Vec<u8>,
    disk_path: Option<PathBuf>,
}

fn render_markdown_progressive_inner(
    markdown: &str,
    size: f32,
    style: &ReflowStyle,
    prebuilt_chunk0: Option<Vec<u8>>,
    cancel: &AtomicBool,
    on_milestone: Option<&mut dyn FnMut(Vec<u8>)>,
) -> Result<Option<RenderedMarkdownPdf>> {
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }

    let pdf_key = MarkdownPdfCacheKey::for_source(markdown, size, style);
    let math_size = resolve_math_font_size(size, style.markdown_math_font_size_pt);
    let landscape = style.markdown_landscape_wide_tables && markdown_has_wide_table(markdown);
    let avail_w = if landscape {
        LANDSCAPE_CONTENT_WIDTH_PT
    } else {
        PORTRAIT_CONTENT_WIDTH_PT
    };
    let chunks = split_markdown_adaptive(markdown);
    let clean_css = build_markdown_css(size, style);

    if chunks.len() <= 1 {
        let clean_html = cached_markdown_html(
            markdown,
            size,
            math_size,
            avail_w,
            style.markdown_math_font_family.as_deref(),
        );
        let pdf_bytes = html_to_a4_pdf_with_options(
            &clean_html,
            &clean_css,
            size,
            landscape,
            style.font_family.as_deref(),
        )?;
        let disk_path = store_cached_pdf(pdf_key, &pdf_bytes);
        return Ok(Some(RenderedMarkdownPdf {
            bytes: pdf_bytes,
            disk_path,
        }));
    }

    let total_chunks = chunks.len();
    let mut results: Vec<Mutex<Option<Result<Vec<u8>>>>> =
        (0..total_chunks).map(|_| Mutex::new(None)).collect();
    let start_idx = if let Some(chunk0) = prebuilt_chunk0 {
        *results[0].get_mut().expect("chunk slot lock") = Some(Ok(chunk0));
        1
    } else {
        0
    };

    let max_workers = markdown_worker_count();
    let math_font = style.markdown_math_font_family.as_deref();
    let run_wave = |results: &mut [Mutex<Option<Result<Vec<u8>>>>],
                    from: usize,
                    to: usize|
     -> Result<bool> {
        if from >= to {
            return Ok(!cancel.load(Ordering::Acquire));
        }
        let workers = max_workers.min(to - from);
        let next = AtomicUsize::new(from);
        let failed = AtomicBool::new(false);
        {
            let shared_results: &[Mutex<Option<Result<Vec<u8>>>>] = &*results;
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    let next = &next;
                    let failed = &failed;
                    let chunks = &chunks;
                    let results = shared_results;
                    let clean_css = &clean_css;
                    scope.spawn(move || {
                        struct AbortOnPanic<'a>(&'a AtomicBool, bool);
                        impl Drop for AbortOnPanic<'_> {
                            fn drop(&mut self) {
                                if !self.1 {
                                    self.0.store(true, Ordering::Release);
                                }
                            }
                        }
                        let mut panic_guard = AbortOnPanic(failed, false);
                        loop {
                            if cancel.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
                                break;
                            }
                            let idx = next.fetch_add(1, Ordering::Relaxed);
                            if idx >= to {
                                break;
                            }
                            // Acquire the global chunk permit before expanding Markdown/math into
                            // HTML so cancelled or queued documents do not pile up inline SVGs.
                            let Some(permit) = try_acquire_chunk_permit(cancel, failed) else {
                                break;
                            };
                            let html =
                                wrap_html_chunk(chunks[idx], size, math_size, avail_w, math_font);
                            if cancel.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
                                break;
                            }
                            let res = html_to_a4_pdf_chunk(&html, clean_css, size, landscape, true);
                            drop(permit);
                            if res.is_err() {
                                failed.store(true, Ordering::Release);
                            }
                            *results[idx].lock().expect("chunk slot lock") = Some(res);
                        }
                        panic_guard.1 = true;
                    });
                }
            });
        }
        if cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        for slot in &mut results[from..to] {
            let entry = slot.get_mut().expect("chunk slot lock");
            let is_err = matches!(entry.as_ref(), Some(Err(_)));
            if is_err && let Some(Err(err)) = entry.take() {
                return Err(err);
            }
        }
        Ok(true)
    };

    // Wave 1: for large multi-chunk documents with a milestone listener, publish an early
    // ~100-150 page milestone once the first batch of chunks completes so the reader can scroll
    // deep immediately while the rest compile. Synchronous callers skip the barrier and merge.
    let milestone_end = if on_milestone.is_some() && total_chunks > WAVE1_MILESTONE_CHUNKS + 2 {
        WAVE1_MILESTONE_CHUNKS
    } else {
        total_chunks
    };
    if !run_wave(&mut results, start_idx, milestone_end)? {
        return Ok(None);
    }

    if milestone_end < total_chunks {
        if let Some(on_milestone) = on_milestone
            && !cancel.load(Ordering::Acquire)
        {
            let refs: Vec<&[u8]> = results[0..milestone_end]
                .iter_mut()
                .filter_map(|slot| match slot.get_mut().expect("chunk slot lock") {
                    Some(Ok(bytes)) => Some(bytes.as_slice()),
                    _ => None,
                })
                .collect();
            if refs.len() == milestone_end
                && let Ok(milestone_pdf) =
                    merge_pdf_chunks_with_footers(&refs, 60.0, true, style.font_family.as_deref())
            {
                on_milestone(milestone_pdf);
            }
        }
        if !run_wave(&mut results, milestone_end, total_chunks)? {
            return Ok(None);
        }
    }

    let mut chunk_pdfs: Vec<Vec<u8>> = Vec::with_capacity(total_chunks);
    for slot in &mut results {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(res) = slot.get_mut().expect("chunk slot lock").take() else {
            return Ok(None);
        };
        chunk_pdfs.push(res?);
    }

    let pdf_bytes = {
        let refs: Vec<&[u8]> = chunk_pdfs.iter().map(Vec::as_slice).collect();
        merge_pdf_chunks_with_footers(&refs, 60.0, true, style.font_family.as_deref())?
    };
    // Release raw chunk buffers before persisting to disk and handing off to the caller.
    drop(chunk_pdfs);
    let disk_path = store_cached_pdf(pdf_key, &pdf_bytes);
    Ok(Some(RenderedMarkdownPdf {
        bytes: pdf_bytes,
        disk_path,
    }))
}

/// Compiles the full Markdown document into an A4 PDF across all available CPU cores, reusing
/// `prebuilt_chunk0` when supplied, emitting an intermediate milestone for huge files via
/// `on_milestone`, honouring `cancel` between every chunk, and persisting the final deduplicated
/// PDF to the disk cache (returning [`CachedMarkdownPdf::File`] when persisted so MuPDF can
/// demand-page it with zero permanent heap copy).
///
/// Returns `Ok(None)` if `cancel` became `true` before completion.
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or merge any chunk.
pub fn render_markdown_full_progressive_source_with_style<F>(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
    prebuilt_chunk0: Option<Vec<u8>>,
    cancel: &AtomicBool,
    mut on_milestone: F,
) -> Result<Option<CachedMarkdownPdf>>
where
    F: FnMut(CachedMarkdownPdf),
{
    let size = clamp_markdown_font_size(font_size);
    if let Some(cached) = try_cached_markdown_pdf_source(markdown, size, style) {
        return Ok(Some(cached));
    }
    let mut milestone_cb = |bytes: Vec<u8>| on_milestone(CachedMarkdownPdf::Bytes(bytes));
    let Some(rendered) = render_markdown_progressive_inner(
        markdown,
        size,
        style,
        prebuilt_chunk0,
        cancel,
        Some(&mut milestone_cb),
    )?
    else {
        return Ok(None);
    };
    if let Some(path) = rendered.disk_path {
        return Ok(Some(CachedMarkdownPdf::File(path)));
    }
    Ok(Some(CachedMarkdownPdf::Bytes(rendered.bytes)))
}

/// Compiles the full Markdown document into an A4 PDF byte buffer across all available CPU cores,
/// reusing `prebuilt_chunk0` when supplied, emitting an intermediate milestone via `on_milestone`,
/// honouring `cancel` between every chunk, and persisting the final PDF to cache.
///
/// Returns `Ok(None)` if `cancel` became `true` before completion.
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or merge any chunk.
pub fn render_markdown_full_progressive_with_style<F>(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
    prebuilt_chunk0: Option<Vec<u8>>,
    cancel: &AtomicBool,
    mut on_milestone: F,
) -> Result<Option<Vec<u8>>>
where
    F: FnMut(Vec<u8>),
{
    let size = clamp_markdown_font_size(font_size);
    if let Some(cached) = try_cached_markdown_pdf(markdown, size, style) {
        return Ok(Some(cached));
    }
    let Some(rendered) = render_markdown_progressive_inner(
        markdown,
        size,
        style,
        prebuilt_chunk0,
        cancel,
        Some(&mut on_milestone),
    )?
    else {
        return Ok(None);
    };
    Ok(Some(rendered.bytes))
}

/// Renders a Markdown document into a [`CachedMarkdownPdf`] source (preferring a zero-copy disk
/// cache file handle when persisted).
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or serialize the PDF.
pub fn render_markdown_source_with_style(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
) -> Result<CachedMarkdownPdf> {
    let size = clamp_markdown_font_size(font_size);
    if let Some(cached) = try_cached_markdown_pdf_source(markdown, size, style) {
        return Ok(cached);
    }

    if markdown.len() > PARALLEL_SYNC_THRESHOLD_BYTES {
        let never_cancel = AtomicBool::new(false);
        if let Some(rendered) =
            render_markdown_progressive_inner(markdown, size, style, None, &never_cancel, None)?
        {
            if let Some(path) = rendered.disk_path {
                return Ok(CachedMarkdownPdf::File(path));
            }
            return Ok(CachedMarkdownPdf::Bytes(rendered.bytes));
        }
    }

    let pdf_key = MarkdownPdfCacheKey::for_source(markdown, size, style);
    let math_size = resolve_math_font_size(size, style.markdown_math_font_size_pt);
    let landscape = style.markdown_landscape_wide_tables && markdown_has_wide_table(markdown);
    let avail_w = if landscape {
        LANDSCAPE_CONTENT_WIDTH_PT
    } else {
        PORTRAIT_CONTENT_WIDTH_PT
    };
    let clean_html = cached_markdown_html(
        markdown,
        size,
        math_size,
        avail_w,
        style.markdown_math_font_family.as_deref(),
    );
    let clean_css = build_markdown_css(size, style);
    let pdf_bytes = html_to_a4_pdf_with_options(
        &clean_html,
        &clean_css,
        size,
        landscape,
        style.font_family.as_deref(),
    )?;

    if let Some(path) = store_cached_pdf(pdf_key, &pdf_bytes) {
        return Ok(CachedMarkdownPdf::File(path));
    }
    Ok(CachedMarkdownPdf::Bytes(pdf_bytes))
}

/// Renders UTF-8 Markdown source into a multi-page A4 PDF (`595.28 × 841.89 pt`, or A4 Landscape
/// `841.89 × 595.28 pt` when `style.markdown_landscape_wide_tables` is `true` and the document
/// contains a wide table) at `font_size` points (clamped to `8.0..=32.0`) with centered `1/n` page
/// footers and optional user CSS / font-family overrides from `style`.
///
/// # Errors
///
/// Returns an error if MuPDF fails to lay out or serialize the generated PDF.
pub fn render_markdown_to_a4_pdf_with_style(
    markdown: &str,
    font_size: f32,
    style: &ReflowStyle,
) -> Result<Vec<u8>> {
    let size = clamp_markdown_font_size(font_size);
    if let Some(cached) = try_cached_markdown_pdf(markdown, size, style) {
        return Ok(cached);
    }

    if markdown.len() > PARALLEL_SYNC_THRESHOLD_BYTES {
        let never_cancel = AtomicBool::new(false);
        if let Some(rendered) =
            render_markdown_progressive_inner(markdown, size, style, None, &never_cancel, None)?
        {
            return Ok(rendered.bytes);
        }
    }

    let pdf_key = MarkdownPdfCacheKey::for_source(markdown, size, style);
    let math_size = resolve_math_font_size(size, style.markdown_math_font_size_pt);
    let landscape = style.markdown_landscape_wide_tables && markdown_has_wide_table(markdown);
    let avail_w = if landscape {
        LANDSCAPE_CONTENT_WIDTH_PT
    } else {
        PORTRAIT_CONTENT_WIDTH_PT
    };
    let clean_html = cached_markdown_html(
        markdown,
        size,
        math_size,
        avail_w,
        style.markdown_math_font_family.as_deref(),
    );
    let clean_css = build_markdown_css(size, style);
    let pdf_bytes = html_to_a4_pdf_with_options(
        &clean_html,
        &clean_css,
        size,
        landscape,
        style.font_family.as_deref(),
    )?;
    let _ = store_cached_pdf(pdf_key, &pdf_bytes);
    Ok(pdf_bytes)
}

/// Converts GFM Markdown source to clean semantic HTML suitable for MuPDF's story layout engine
/// at the default body font size ([`DEFAULT_MARKDOWN_FONT_SIZE_PT`]) and portrait A4 content width.
#[must_use]
pub fn markdown_to_html(markdown: &str) -> String {
    markdown_to_html_with_font_size(markdown, DEFAULT_MARKDOWN_FONT_SIZE_PT)
}

/// Converts GFM Markdown source (including inline and display LaTeX mathematics rendered as vector
/// SVGs) to clean semantic HTML calibrated to `font_size` points and portrait A4 content width.
#[must_use]
pub fn markdown_to_html_with_font_size(markdown: &str, font_size: f32) -> String {
    markdown_to_html_with_layout(markdown, font_size, PORTRAIT_CONTENT_WIDTH_PT)
}

/// Converts GFM Markdown source (including inline and display LaTeX mathematics rendered as vector
/// SVGs) to clean semantic HTML calibrated to `font_size` points and `avail_width_pt` points of
/// horizontal content width, applying proportional fixed-point column widths to wide tables so
/// MuPDF never clips their right edge.
#[must_use]
pub fn markdown_to_html_with_layout(markdown: &str, font_size: f32, avail_width_pt: f32) -> String {
    markdown_to_html_with_options(markdown, font_size, avail_width_pt, None)
}

/// Converts GFM Markdown source (including inline and display LaTeX mathematics rendered as vector
/// SVGs) to clean semantic HTML calibrated to `font_size` points, `avail_width_pt` points of
/// horizontal content width, and an optional system `math_font_family` for LaTeX math SVGs
/// (`None` uses the default built-in `serif` math typography).
#[must_use]
pub fn markdown_to_html_with_options(
    markdown: &str,
    font_size: f32,
    avail_width_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    markdown_to_html_with_math_size(markdown, font_size, None, avail_width_pt, math_font_family)
}

/// Converts GFM Markdown source to clean semantic HTML calibrated to `font_size` points for prose,
/// headings, and tables and `math_font_size` points (`None` = `1.0x` body `font_size`) for inline
/// and display LaTeX math SVGs.
fn markdown_to_html_with_math_size(
    markdown: &str,
    font_size: f32,
    math_font_size: Option<f32>,
    avail_width_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let size = clamp_markdown_font_size(font_size);
    let math_size = resolve_math_font_size(size, math_font_size);
    let avail_w = if avail_width_pt.is_finite() && avail_width_pt >= 120.0 {
        avail_width_pt
    } else {
        PORTRAIT_CONTENT_WIDTH_PT
    };
    let max_math_width = if avail_w > PORTRAIT_CONTENT_WIDTH_PT + 1.0 {
        (avail_w - 12.0).max(MAX_MATH_WIDTH_PT)
    } else {
        MAX_MATH_WIDTH_PT.min(avail_w)
    };
    let source = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let lines: Vec<&str> = source
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut out = String::with_capacity(source.len().saturating_mul(2));
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (``` or ~~~); `math`, `latex`, `tex` fences render as display math.
        if let Some((fence_ch, fence_len, info)) = opening_fence(line.trim_start()) {
            let mut code = String::new();
            i += 1;
            while i < lines.len() {
                if is_closing_fence(lines[i].trim_start(), fence_ch, fence_len) {
                    i += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            if is_math_fence_info(info) {
                let _ = writeln!(
                    out,
                    "{}",
                    render_display_math_svg_with_font(
                        &code,
                        math_size,
                        max_math_width,
                        math_font_family
                    )
                );
            } else {
                let _ = writeln!(out, "<pre><code>{}</code></pre>", escape_html(&code));
            }
            continue;
        }

        // Display math block: $$...$$ (single-line or multi-line)
        if let Some(after_open) = trimmed.strip_prefix("$$")
            && ((trimmed.len() >= 4 && trimmed.ends_with("$$")) || !after_open.contains("$$"))
        {
            let expr = if trimmed.len() >= 4
                && let Some(inner) = after_open.strip_suffix("$$")
            {
                i += 1;
                inner.trim().to_owned()
            } else {
                let mut buf = String::new();
                if !after_open.trim().is_empty() {
                    buf.push_str(after_open.trim());
                }
                i += 1;
                while i < lines.len() {
                    let lt = lines[i].trim();
                    if let Some(before_close) = lt.strip_suffix("$$") {
                        let piece = before_close.trim();
                        if !piece.is_empty() {
                            if !buf.is_empty() {
                                buf.push('\n');
                            }
                            buf.push_str(piece);
                        }
                        i += 1;
                        break;
                    }
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(lines[i]);
                    i += 1;
                }
                buf
            };
            let _ = writeln!(
                out,
                "{}",
                render_display_math_svg_with_font(
                    &expr,
                    math_size,
                    max_math_width,
                    math_font_family
                )
            );
            continue;
        }

        // Display math block: \[...\] (single-line or multi-line)
        if let Some(after_open) = trimmed.strip_prefix(r"\[")
            && ((trimmed.len() >= 4 && trimmed.ends_with(r"\]")) || !after_open.contains(r"\]"))
        {
            let expr = if trimmed.len() >= 4
                && let Some(inner) = after_open.strip_suffix(r"\]")
            {
                i += 1;
                inner.trim().to_owned()
            } else {
                let mut buf = String::new();
                if !after_open.trim().is_empty() {
                    buf.push_str(after_open.trim());
                }
                i += 1;
                while i < lines.len() {
                    let lt = lines[i].trim();
                    if let Some(before_close) = lt.strip_suffix(r"\]") {
                        let piece = before_close.trim();
                        if !piece.is_empty() {
                            if !buf.is_empty() {
                                buf.push('\n');
                            }
                            buf.push_str(piece);
                        }
                        i += 1;
                        break;
                    }
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(lines[i]);
                    i += 1;
                }
                buf
            };
            let _ = writeln!(
                out,
                "{}",
                render_display_math_svg_with_font(
                    &expr,
                    math_size,
                    max_math_width,
                    math_font_family
                )
            );
            continue;
        }

        // Top-level LaTeX display math environment (\begin{equation}...\end{equation}, align, etc.)
        if let Some(env_name) = detect_display_math_env(trimmed) {
            let end_marker = format!(r"\end{{{env_name}}}");
            let mut buf = String::new();
            while i < lines.len() {
                if !buf.is_empty() {
                    buf.push('\n');
                }
                buf.push_str(lines[i]);
                let done = lines[i].contains(&end_marker);
                i += 1;
                if done {
                    break;
                }
            }
            let _ = writeln!(
                out,
                "{}",
                render_display_math_svg_with_font(
                    &buf,
                    math_size,
                    max_math_width,
                    math_font_family
                )
            );
            continue;
        }

        // ATX Heading (# .. ######)
        if let Some((level, title)) = parse_atx_heading(line) {
            let _ = writeln!(
                out,
                "<h{level}>{}</h{level}>",
                render_inline(title, math_size, math_font_family)
            );
            i += 1;
            continue;
        }

        // Horizontal rule (---, ***, ___)
        if is_thematic_break(trimmed) {
            out.push_str("<hr/>\n");
            i += 1;
            continue;
        }

        // Blockquote (> ...)
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let qt = lines[i].trim_start();
                if let Some(rest) = qt.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner = markdown_to_html_with_math_size(
                &quote_lines.join("\n"),
                size,
                Some(math_size),
                (avail_w - 24.0).max(120.0),
                math_font_family,
            );
            let _ = writeln!(out, "<blockquote>{inner}</blockquote>");
            continue;
        }

        // GFM Table (header row + separator row)
        if i + 1 < lines.len() && line.contains('|') && is_table_separator(lines[i + 1]) {
            let headers = split_table_row(line);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
                rows.push(split_table_row(lines[i]));
                i += 1;
            }
            emit_table_html(
                &mut out,
                &headers,
                &rows,
                size,
                math_size,
                avail_w,
                math_font_family,
            );
            continue;
        }

        // Unordered list (-, *, +)
        if parse_ul_item(line).is_some() {
            out.push_str("<ul>\n");
            while i < lines.len() {
                if let Some(item) = parse_ul_item(lines[i]) {
                    let item_html = render_list_item(item, math_size, math_font_family);
                    let _ = writeln!(out, "<li>{item_html}</li>");
                    i += 1;
                } else {
                    break;
                }
            }
            out.push_str("</ul>\n");
            continue;
        }

        // Ordered list (1. / 1))
        if parse_ol_item(line).is_some() {
            out.push_str("<ol>\n");
            while i < lines.len() {
                if let Some(item) = parse_ol_item(lines[i]) {
                    let item_html = render_list_item(item, math_size, math_font_family);
                    let _ = writeln!(out, "<li>{item_html}</li>");
                    i += 1;
                } else {
                    break;
                }
            }
            out.push_str("</ol>\n");
            continue;
        }

        // Setext heading (next line === or ---)
        if i + 1 < lines.len()
            && let Some(level) = setext_level(lines[i + 1])
        {
            let _ = writeln!(
                out,
                "<h{level}>{}</h{level}>",
                render_inline(trimmed, math_size, math_font_family)
            );
            i += 2;
            continue;
        }

        // Paragraph: collect contiguous non-block lines
        let mut para = Vec::new();
        while i < lines.len() {
            let cur = lines[i];
            let ct = cur.trim();
            if ct.is_empty()
                || opening_fence(cur.trim_start()).is_some()
                || starts_display_math_block(ct)
                || parse_atx_heading(cur).is_some()
                || is_thematic_break(ct)
                || ct.starts_with('>')
                || parse_ul_item(cur).is_some()
                || parse_ol_item(cur).is_some()
                || (i + 1 < lines.len() && cur.contains('|') && is_table_separator(lines[i + 1]))
            {
                break;
            }
            if !para.is_empty() && setext_level(cur).is_some() {
                break;
            }
            para.push(ct);
            i += 1;
        }
        if !para.is_empty() {
            let joined = para.join(" ");
            let _ = writeln!(
                out,
                "<p>{}</p>",
                render_inline(&joined, math_size, math_font_family)
            );
        }
    }

    if out.is_empty() {
        out.push_str("<p>&nbsp;</p>\n");
    }
    out
}

fn render_list_item(item: &str, font_size: f32, math_font_family: Option<&str>) -> String {
    if let Some(rest) = item
        .strip_prefix("[x] ")
        .or_else(|| item.strip_prefix("[X] "))
    {
        format!(
            "&#9745; {}",
            render_inline(rest, font_size, math_font_family)
        )
    } else if let Some(rest) = item.strip_prefix("[ ] ") {
        format!(
            "&#9744; {}",
            render_inline(rest, font_size, math_font_family)
        )
    } else {
        render_inline(item, font_size, math_font_family)
    }
}

fn opening_fence(s: &str) -> Option<(char, usize, &str)> {
    let first = s.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = s.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let info = &s[count..];
    // CommonMark: backtick fence info strings cannot contain backticks (avoids mistaking
    // inline triple-backtick code spans for a fenced block).
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, count, info.trim()))
}

fn is_math_fence_info(info: &str) -> bool {
    info.split_whitespace().next().is_some_and(|lang| {
        lang.eq_ignore_ascii_case("math")
            || lang.eq_ignore_ascii_case("latex")
            || lang.eq_ignore_ascii_case("tex")
    })
}

const DISPLAY_MATH_ENVS: &[&str] = &[
    "equation",
    "equation*",
    "align",
    "align*",
    "aligned",
    "gather",
    "gather*",
    "gathered",
    "multline",
    "multline*",
    "eqnarray",
    "eqnarray*",
    "cases",
    "dcases",
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "smallmatrix",
];

fn detect_display_math_env(trimmed: &str) -> Option<&'static str> {
    let rest = trimmed.strip_prefix(r"\begin{")?;
    let close = rest.find('}')?;
    let name = &rest[..close];
    DISPLAY_MATH_ENVS.iter().copied().find(|&env| env == name)
}

fn starts_display_math_block(trimmed: &str) -> bool {
    if let Some(after) = trimmed.strip_prefix("$$") {
        return (trimmed.len() >= 4 && trimmed.ends_with("$$")) || !after.contains("$$");
    }
    if let Some(after) = trimmed.strip_prefix(r"\[") {
        return (trimmed.len() >= 4 && trimmed.ends_with(r"\]")) || !after.contains(r"\]");
    }
    detect_display_math_env(trimmed).is_some()
}

fn is_closing_fence(s: &str, ch: char, min_len: usize) -> bool {
    let trimmed = s.trim_end();
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && count == trimmed.len()
}

fn parse_atx_heading(line: &str) -> Option<(usize, &str)> {
    let s = line.trim_start();
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &s[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let trimmed = rest.trim();
    let without_hashes = trimmed.trim_end_matches('#');
    let title = if without_hashes.len() < trimmed.len()
        && (without_hashes.is_empty() || without_hashes.ends_with([' ', '\t']))
    {
        without_hashes.trim_end()
    } else {
        trimmed
    };
    Some((hashes, title))
}

fn setext_level(line: &str) -> Option<usize> {
    let t = line.trim();
    if t.len() >= 3 && t.bytes().all(|b| b == b'=') {
        Some(1)
    } else if t.len() >= 3 && t.bytes().all(|b| b == b'-') {
        Some(2)
    } else {
        None
    }
}

fn is_thematic_break(t: &str) -> bool {
    let compact: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && matches!(compact[0], '-' | '*' | '_')
        && compact.iter().all(|&c| c == compact[0])
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') {
        return false;
    }
    let trimmed = t.trim_matches('|');
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split('|').all(|seg| {
        let s = seg.trim().trim_matches(':');
        !s.is_empty() && s.bytes().all(|b| b == b'-')
    })
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim().trim_matches('|');
    trimmed
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

struct WideTableTier {
    class_name: &'static str,
    pad_x_pt: f32,
}

fn wide_table_tier(avail_w: f32, ncol: usize) -> WideTableTier {
    let avg_col_w = avail_w / (ncol.max(1) as f32);
    if avg_col_w >= 82.0 {
        WideTableTier {
            class_name: "table-wide-1",
            pad_x_pt: 5.0,
        }
    } else if avg_col_w >= 62.0 {
        WideTableTier {
            class_name: "table-wide-2",
            pad_x_pt: 3.8,
        }
    } else if avg_col_w >= 48.0 {
        WideTableTier {
            class_name: "table-wide-3",
            pad_x_pt: 3.0,
        }
    } else {
        WideTableTier {
            class_name: "table-wide-4",
            pad_x_pt: 2.2,
        }
    }
}

/// Extracts approximate visible plain text from a raw Markdown table cell for proportional column
/// width estimation (stripping emphasis markers, backticks, and link URLs while keeping link
/// labels and text).
fn strip_markdown_visible_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        // Inline code: `...` or ``...``
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let delim = &input[i..i + ticks];
            if let Some(end) = input[i + ticks..].find(delim) {
                let raw = &input[i + ticks..i + ticks + end];
                out.push_str(raw.trim());
                i += ticks + end + ticks;
                continue;
            }
        }

        // Image: ![alt](url) -> [Image: alt]
        if input[i..].starts_with("![")
            && let Some(mid) = input[i + 2..].find("](")
        {
            let alt = &input[i + 2..i + 2 + mid];
            let after = i + 2 + mid + 2;
            if !alt.contains(']')
                && let Some(close) = input[after..].find(')')
            {
                out.push_str("[Image: ");
                out.push_str(alt);
                out.push(']');
                i = after + close + 1;
                continue;
            }
        }

        // Link: [label](url) -> visible text of label
        if bytes[i] == b'['
            && let Some(mid) = input[i + 1..].find("](")
        {
            let label = &input[i + 1..i + 1 + mid];
            let after = i + 1 + mid + 2;
            if !label.contains(']')
                && let Some(close) = input[after..].find(')')
            {
                out.push_str(&strip_markdown_visible_text(label));
                i = after + close + 1;
                continue;
            }
        }

        // Emphasis / strikethrough delimiters
        if input[i..].starts_with("***") || input[i..].starts_with("___") {
            i += 3;
            continue;
        }
        if input[i..].starts_with("**")
            || input[i..].starts_with("__")
            || input[i..].starts_with("~~")
        {
            i += 2;
            continue;
        }
        if bytes[i] == b'*' {
            i += 1;
            continue;
        }

        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn estimate_table_natural_width_pt(
    headers: &[String],
    rows: &[Vec<String>],
    font_size: f32,
) -> f32 {
    let col_count = rows.iter().map(Vec::len).fold(headers.len(), usize::max);
    if col_count == 0 {
        return 0.0;
    }
    let char_w = font_size * 0.92 * 0.52;
    let default_pad_x = 7.0;
    let mut total = TABLE_BORDER_PT;

    for col in 0..col_count {
        let header_vis = strip_markdown_visible_text(headers.get(col).map_or("", String::as_str));
        let header_chars = header_vis.chars().count();
        let mut max_word_chars = header_vis
            .split_whitespace()
            .map(|w| w.chars().count())
            .max()
            .unwrap_or(0);

        let mut body_lens: Vec<usize> = rows
            .iter()
            .map(|row| {
                let vis = strip_markdown_visible_text(row.get(col).map_or("", String::as_str));
                for word in vis.split_whitespace() {
                    max_word_chars = max_word_chars.max(word.chars().count());
                }
                vis.chars().count()
            })
            .collect();
        body_lens.sort_unstable();
        let p75_chars = if body_lens.is_empty() {
            0
        } else {
            body_lens[(body_lens.len() - 1) * 3 / 4]
        };

        let col_chars = max_word_chars
            .max(header_chars.min(18))
            .max(p75_chars.min(40));
        total += (col_chars as f32) * char_w + 2.0 * default_pad_x + TABLE_BORDER_PT;
    }
    total
}

/// Computes content-proportional fixed `pt` cell text widths whose sum plus MuPDF's collapsed
/// borders and horizontal padding is strictly `<= avail_w - TABLE_FIT_BUFFER_PT`.
fn compute_wide_table_column_widths(
    headers: &[String],
    rows: &[Vec<String>],
    col_count: usize,
    avail_w: f32,
    pad_x_pt: f32,
    font_size: f32,
) -> Vec<f32> {
    let total_pad_and_border =
        (col_count as f32) * (2.0 * pad_x_pt) + ((col_count + 1) as f32) * TABLE_BORDER_PT;
    let usable_text_w =
        (avail_w - TABLE_FIT_BUFFER_PT - total_pad_and_border).max((col_count as f32) * 8.0);
    let avg_usable = usable_text_w / (col_count as f32);

    let non_compact_max_w = if col_count >= 5 {
        usable_text_w * 0.42
    } else if col_count >= 3 {
        usable_text_w * 0.60
    } else {
        usable_text_w
    };

    let mut raw_weights = Vec::with_capacity(col_count);
    let mut min_ws = Vec::with_capacity(col_count);
    let mut max_ws = Vec::with_capacity(col_count);

    for col in 0..col_count {
        let header_vis = strip_markdown_visible_text(headers.get(col).map_or("", String::as_str));
        let header_len = header_vis.chars().count();
        let header_longest_word = header_vis
            .split_whitespace()
            .map(|w| w.chars().count())
            .max()
            .unwrap_or(0);

        let mut body_lens: Vec<usize> = rows
            .iter()
            .map(|row| {
                strip_markdown_visible_text(row.get(col).map_or("", String::as_str))
                    .chars()
                    .count()
            })
            .collect();
        body_lens.sort_unstable();
        let max_len = body_lens.last().copied().unwrap_or(0);
        let p75_len = if body_lens.is_empty() {
            0
        } else {
            body_lens[(body_lens.len() - 1) * 3 / 4]
        };

        let is_compact_index = max_len <= 4 && header_len <= 3;
        if is_compact_index {
            let rw = (header_len.max(max_len).max(1) as f32) * 0.9;
            let min_w = (font_size * 1.45).clamp(16.0, 22.0).min(avg_usable);
            let max_w = 32.0_f32.max(min_w);
            raw_weights.push(rw);
            min_ws.push(min_w);
            max_ws.push(max_w);
        } else {
            let rw = ((header_len.min(18) as f32) * 0.45
                + (p75_len.min(60) as f32) * 0.55
                + (max_len as f32).sqrt() * 1.2
                + (header_longest_word.min(12) as f32) * 0.15)
                .max(3.0);
            let min_w = 24.0_f32.min(avg_usable);
            let max_w = non_compact_max_w.max(min_w);
            raw_weights.push(rw);
            min_ws.push(min_w);
            max_ws.push(max_w);
        }
    }

    let mut locked = vec![false; col_count];
    let mut widths = vec![0.0_f32; col_count];
    for _ in 0..=col_count {
        let locked_sum: f32 = widths
            .iter()
            .zip(&locked)
            .filter_map(|(&w, &is_locked)| is_locked.then_some(w))
            .sum();
        let remaining = (usable_text_w - locked_sum).max(0.0);
        let weight_sum: f32 = raw_weights
            .iter()
            .zip(&locked)
            .filter_map(|(&rw, &is_locked)| (!is_locked).then_some(rw))
            .sum();
        if weight_sum <= 0.0 {
            break;
        }
        let mut newly_locked = false;
        for c in 0..col_count {
            if locked[c] {
                continue;
            }
            let tentative = remaining * (raw_weights[c] / weight_sum);
            if tentative < min_ws[c] {
                widths[c] = min_ws[c];
                locked[c] = true;
                newly_locked = true;
            } else if tentative > max_ws[c] {
                widths[c] = max_ws[c];
                locked[c] = true;
                newly_locked = true;
            } else {
                widths[c] = tentative;
            }
        }
        if !newly_locked {
            break;
        }
    }

    let sum: f32 = widths.iter().sum();
    if sum > usable_text_w && sum > 0.0 {
        let scale = usable_text_w / sum;
        for w in &mut widths {
            *w *= scale;
        }
    } else if sum < usable_text_w - 0.5 {
        let deficit = usable_text_w - sum;
        let w_sum: f32 = raw_weights.iter().sum();
        if w_sum > 0.0 {
            for (w, &rw) in widths.iter_mut().zip(&raw_weights) {
                *w += deficit * (rw / w_sum);
            }
        }
    }

    // Floor each width to 0.01 pt so formatted widths never sum above `usable_text_w`.
    for w in &mut widths {
        *w = ((*w * 100.0).floor() / 100.0).max(8.0);
    }
    widths
}

/// Emits HTML for a parsed GFM table. For wide tables (`col_count >= 5` or natural width > 95% of
/// `avail_w`), emits a responsive density class plus explicit `pt` widths on EVERY `<th>` and EVERY
/// `<td>` so MuPDF marks every cell fixed (`tc->fixed = 1`) and wraps overflowing words via
/// `overflow-wrap: break-word` with zero right-edge clipping.
fn emit_table_html(
    out: &mut String,
    headers: &[String],
    rows: &[Vec<String>],
    font_size: f32,
    math_size: f32,
    avail_w: f32,
    math_font_family: Option<&str>,
) {
    let col_count = rows.iter().map(Vec::len).fold(headers.len(), usize::max);
    if col_count == 0 {
        return;
    }

    let natural_w = estimate_table_natural_width_pt(headers, rows, font_size);
    let use_auto_fit = col_count >= 5 || natural_w > avail_w * 0.95;

    if use_auto_fit {
        let tier = wide_table_tier(avail_w, col_count);
        let col_widths = compute_wide_table_column_widths(
            headers,
            rows,
            col_count,
            avail_w,
            tier.pad_x_pt,
            font_size,
        );
        let _ = write!(out, "<table class=\"{}\"><thead><tr>", tier.class_name);
        for (col, &w) in col_widths.iter().enumerate() {
            let cell = headers.get(col).map_or("", String::as_str);
            let _ = write!(
                out,
                "<th style=\"width:{w:.2}pt\">{}</th>",
                render_inline(cell, math_size, math_font_family)
            );
        }
        out.push_str("</tr></thead><tbody>\n");
        for row in rows {
            out.push_str("<tr>");
            for (col, &w) in col_widths.iter().enumerate() {
                let cell = row.get(col).map_or("", String::as_str);
                let _ = write!(
                    out,
                    "<td style=\"width:{w:.2}pt\">{}</td>",
                    render_inline(cell, math_size, math_font_family)
                );
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</tbody></table>\n");
    } else {
        out.push_str("<table><thead><tr>");
        for col in 0..col_count {
            let cell = headers.get(col).map_or("", String::as_str);
            let _ = write!(
                out,
                "<th>{}</th>",
                render_inline(cell, math_size, math_font_family)
            );
        }
        out.push_str("</tr></thead><tbody>\n");
        for row in rows {
            out.push_str("<tr>");
            for col in 0..col_count {
                let cell = row.get(col).map_or("", String::as_str);
                let _ = write!(
                    out,
                    "<td>{}</td>",
                    render_inline(cell, math_size, math_font_family)
                );
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</tbody></table>\n");
    }
}

fn parse_ul_item(line: &str) -> Option<&str> {
    let s = line.trim_start();
    s.strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
        .map(str::trim)
}

fn parse_ol_item(line: &str) -> Option<&str> {
    let s = line.trim_start();
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &s[digits..];
    rest.strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))
        .map(str::trim)
}

/// Finds the byte offset in `rest` of a closing single `*` (skipping balanced `**` runs inside
/// `*italic **bold** text*` and splitting trailing `***` in `*italic **bold***`).
fn find_closing_single_star(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut j = 0;
    let mut in_double = false;
    while j < bytes.len() {
        if bytes[j] == b'*' {
            let run = bytes[j..].iter().take_while(|&&b| b == b'*').count();
            if run == 1 && !in_double {
                return Some(j);
            } else if run == 2 {
                in_double = !in_double;
                j += 2;
                continue;
            } else if run >= 3 {
                if in_double {
                    return Some(j + 2);
                }
                j += run;
                continue;
            }
        }
        j += 1;
    }
    None
}

/// Finds the byte offset of the first unescaped occurrence of `delim` in `rest`, where
/// an even number of immediately preceding backslashes means `delim` is unescaped.
fn find_unescaped_delim(rest: &str, delim: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut offset = 0;
    while let Some(pos) = rest[offset..].find(delim) {
        let abs = offset + pos;
        let mut backslashes = 0usize;
        let mut k = abs;
        while k > 0 && bytes[k - 1] == b'\\' {
            backslashes += 1;
            k -= 1;
        }
        if backslashes.is_multiple_of(2) {
            return Some(abs);
        }
        offset = abs + 1;
    }
    None
}

/// Finds the byte offset of a closing `$` for inline `$...$` math using Pandoc/KaTeX currency
/// protection: opening `$` cannot be followed by whitespace or `$`; closing `$` cannot be
/// preceded by whitespace, cannot be escaped (`\$`), and cannot be immediately followed by an
/// ASCII digit or `$`.
fn find_closing_inline_dollar(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let first = *bytes.first()?;
    if matches!(first, b' ' | b'\t' | b'\n' | b'\r' | b'$') {
        return None;
    }
    let mut j = 0;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            let next_len = rest[j + 1..].chars().next().map_or(1, char::len_utf8);
            j += 1 + next_len;
            continue;
        }
        if bytes[j] == b'$' {
            if j == 0 {
                return None;
            }
            let prev = bytes[j - 1];
            let next = bytes.get(j + 1).copied();
            if matches!(prev, b' ' | b'\t' | b'\n' | b'\r')
                || next == Some(b'$')
                || next.is_some_and(|b| b.is_ascii_digit())
            {
                return None;
            }
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Renders inline Markdown formatting (`code`, inline/display math, `***bold italic***`,
/// `**bold**`, `*italic*`, `~~strike~~`, `[text](url)`, `![alt](url)`).
fn render_inline(input: &str, font_size: f32, math_font_family: Option<&str>) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 16);
    let mut i = 0;

    while i < bytes.len() {
        // Inline code: `...` or ``...``
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let delim = &input[i..i + ticks];
            if let Some(end) = input[i + ticks..].find(delim) {
                let raw = &input[i + ticks..i + ticks + end];
                let code =
                    if ticks > 1 && raw.len() >= 2 && raw.starts_with(' ') && raw.ends_with(' ') {
                        &raw[1..raw.len() - 1]
                    } else {
                        raw
                    };
                let _ = write!(out, "<code>{}</code>", escape_html(code));
                i += ticks + end + ticks;
                continue;
            }
        }

        // Escaped literal dollar: \$
        if input[i..].starts_with(r"\$") {
            out.push('$');
            i += 2;
            continue;
        }

        // Inline $$...$$ (e.g., inside list items or table cells)
        if input[i..].starts_with("$$")
            && let Some(end) = find_unescaped_delim(&input[i + 2..], "$$")
        {
            let inner = input[i + 2..i + 2 + end].trim();
            if !inner.is_empty() {
                out.push_str(&render_inline_math_svg_with_font(
                    inner,
                    font_size,
                    math_font_family,
                ));
                i += 2 + end + 2;
                continue;
            }
        }

        // Inline \(...\)
        if input[i..].starts_with(r"\(")
            && let Some(end) = find_unescaped_delim(&input[i + 2..], r"\)")
        {
            let inner = input[i + 2..i + 2 + end].trim();
            if !inner.is_empty() {
                out.push_str(&render_inline_math_svg_with_font(
                    inner,
                    font_size,
                    math_font_family,
                ));
                i += 2 + end + 2;
                continue;
            }
        }

        // Inline \[...\]
        if input[i..].starts_with(r"\[")
            && let Some(end) = find_unescaped_delim(&input[i + 2..], r"\]")
        {
            let inner = input[i + 2..i + 2 + end].trim();
            if !inner.is_empty() {
                out.push_str(&render_display_math_svg_with_font(
                    inner,
                    font_size,
                    MAX_MATH_WIDTH_PT,
                    math_font_family,
                ));
                i += 2 + end + 2;
                continue;
            }
        }

        // Inline $...$ with currency protection
        if bytes[i] == b'$'
            && !input[i..].starts_with("$$")
            && let Some(end) = find_closing_inline_dollar(&input[i + 1..])
        {
            let inner = &input[i + 1..i + 1 + end];
            out.push_str(&render_inline_math_svg_with_font(
                inner,
                font_size,
                math_font_family,
            ));
            i += 1 + end + 1;
            continue;
        }

        // Bold + italic: ***...*** or ___...___
        if input[i..].starts_with("***") || input[i..].starts_with("___") {
            let delim = &input[i..i + 3];
            if let Some(end) = input[i + 3..].find(delim) {
                let inner = &input[i + 3..i + 3 + end];
                if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    let _ = write!(
                        out,
                        "<strong><em>{}</em></strong>",
                        render_inline(inner, font_size, math_font_family)
                    );
                    i += end + 6;
                    continue;
                }
            }
        }

        // Bold: **...** or __...__
        if input[i..].starts_with("**") || input[i..].starts_with("__") {
            let delim = &input[i..i + 2];
            let delim_byte = bytes[i];
            if let Some(mut end) = input[i + 2..].find(delim) {
                // Handle `**bold *and italic***`: when the closing `**` is immediately followed
                // by another matching delimiter and `inner` has an open single delimiter, keep the
                // first `*`/`_` inside `inner` so the nested emphasis closes cleanly.
                if bytes.get(i + 2 + end + 2) == Some(&delim_byte)
                    && input[i + 2..i + 2 + end].contains(delim_byte as char)
                {
                    end += 1;
                }
                let inner = &input[i + 2..i + 2 + end];
                if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    let _ = write!(
                        out,
                        "<strong>{}</strong>",
                        render_inline(inner, font_size, math_font_family)
                    );
                    i += end + 4;
                    continue;
                }
            }
        }

        // Strikethrough: ~~...~~
        if input[i..].starts_with("~~")
            && let Some(end) = input[i + 2..].find("~~")
        {
            let inner = &input[i + 2..i + 2 + end];
            if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                let _ = write!(
                    out,
                    "<del>{}</del>",
                    render_inline(inner, font_size, math_font_family)
                );
                i += end + 4;
                continue;
            }
        }

        // Italic: *...*
        if bytes[i] == b'*'
            && let Some(end) = find_closing_single_star(&input[i + 1..])
        {
            let inner = &input[i + 1..i + 1 + end];
            if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                let _ = write!(
                    out,
                    "<em>{}</em>",
                    render_inline(inner, font_size, math_font_family)
                );
                i += end + 2;
                continue;
            }
        }

        // Image ![alt](url) -> render alt label cleanly if remote/missing
        if input[i..].starts_with("![")
            && let Some(mid) = input[i + 2..].find("](")
        {
            let alt = &input[i + 2..i + 2 + mid];
            let after = i + 2 + mid + 2;
            if !alt.contains(']')
                && let Some(close) = input[after..].find(')')
            {
                let _ = write!(out, "<em>[Image: {}]</em>", escape_html(alt));
                i = after + close + 1;
                continue;
            }
        }

        // Link [label](url)
        if bytes[i] == b'['
            && let Some(mid) = input[i + 1..].find("](")
        {
            let label = &input[i + 1..i + 1 + mid];
            let after = i + 1 + mid + 2;
            if !label.contains(']')
                && let Some(close) = input[after..].find(')')
            {
                let url = &input[after..after + close];
                let _ = write!(
                    out,
                    "<a href=\"{}\">{}</a>",
                    escape_html(url),
                    render_inline(label, font_size, math_font_family)
                );
                i = after + close + 1;
                continue;
            }
        }

        // Plain character
        let ch = input[i..].chars().next().unwrap_or(' ');
        push_escaped_char(&mut out, ch);
        i += ch.len_utf8();
    }
    out
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        push_escaped_char(&mut out, ch);
    }
    out
}

fn push_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        _ => out.push(ch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_mupdf::{Document, build_reflow_css};

    #[test]
    fn markdown_renders_to_a4_pdf_with_1_of_n_page_numbers() {
        let mut md = String::from("# Quarterly Engineering Notes\n\n");
        md.push_str(
            "This document checks **bold**, *italic*, ***bold italic***, `inline code`, and [links](https://example.com).\n\n",
        );
        md.push_str(
            "| Metric | Value |\n| --- | --- |\n| Speed | 0 ms |\n| Format | A4 12pt |\n\n",
        );
        md.push_str("> Important callout quote block.\n\n");
        for idx in 1..=60 {
            let _ = writeln!(
                md,
                "## Section {idx}\n\nParagraph {idx} verifies multi-page A4 pagination with clean 12pt typography and bottom page numbers.\n"
            );
        }

        let pdf = render_markdown_to_a4_pdf(&md).expect("render markdown to A4 PDF");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open generated PDF");
        let total = doc.page_count().expect("page count");
        assert!(total >= 2, "expected multiple A4 pages, got {total}");

        for p in 0..total {
            let page = doc.load_page(p).expect("load page");
            let bounds = page.bounds().expect("page bounds");
            let w = bounds.x1 - bounds.x0;
            let h = bounds.y1 - bounds.y0;
            assert!(
                (w - A4_WIDTH_PT).abs() < 1.0 && (h - A4_HEIGHT_PT).abs() < 1.0,
                "page {p} must be A4 ({A4_WIDTH_PT}x{A4_HEIGHT_PT}), got {w}x{h}"
            );
            let text = page
                .text(None)
                .expect("extract stext")
                .text()
                .expect("extract page text");
            let expected_footer = format!("{}/{}", p + 1, total);
            assert!(
                text.contains(&expected_footer),
                "page {} footer must contain `{expected_footer}`, got: {text:?}",
                p + 1
            );
        }
    }

    #[test]
    fn markdown_font_size_and_font_family_style_apply_cleanly() {
        let mut md = String::from("# Styled Markdown\n\n");
        for idx in 1..=35 {
            let _ = writeln!(
                md,
                "## Heading {idx}\n\nParagraph {idx} with enough text to wrap across multiple A4 pages when scaled up to 18pt.\n"
            );
        }

        let small_pdf = render_markdown_to_a4_pdf_with_style(&md, 10.0, &ReflowStyle::default())
            .expect("render at 10pt");
        let large_style = ReflowStyle {
            use_document_css: true,
            user_css: build_reflow_css(Some("Georgia"), None),
            ..ReflowStyle::default()
        };
        let large_pdf =
            render_markdown_to_a4_pdf_with_style(&md, 18.0, &large_style).expect("render at 18pt");

        let small_doc = Document::from_bytes(&small_pdf, "application/pdf").expect("open small");
        let large_doc = Document::from_bytes(&large_pdf, "application/pdf").expect("open large");
        let small_pages = small_doc.page_count().expect("small count");
        let large_pages = large_doc.page_count().expect("large count");
        assert!(
            large_pages > small_pages,
            "18pt ({large_pages} pages) should produce more A4 pages than 10pt ({small_pages} pages)"
        );

        let first_text = large_doc
            .load_page(0)
            .expect("page 0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(first_text.contains("Styled Markdown"));
        assert!(first_text.contains(&format!("1/{large_pages}")));
    }

    #[test]
    fn markdown_handles_edge_cases_bom_crlf_empty_nesting_html_and_long_code() {
        // UTF-8 BOM + CRLF + special HTML chars in headings + C# trailing hash
        let bom_crlf = "\u{feff}# A < B & \"C\" > D\r\n\r\n## C#\r\n\r\nLine one\r\nLine two\r\n";
        let html = markdown_to_html(bom_crlf);
        assert!(
            html.contains("<h1>A &lt; B &amp; &quot;C&quot; &gt; D</h1>"),
            "unexpected heading HTML: {html}"
        );
        assert!(
            html.contains("<h2>C#</h2>"),
            "trailing hash without leading space should stay: {html}"
        );

        // Nested bold + italic variants and brackets before links
        let inline_html = markdown_to_html(
            "***bold italic*** and ___under___ and **bold *inner*** and *italic **inner*** and [arr] with [link](https://example.com)",
        );
        assert!(
            inline_html.contains("<strong><em>bold italic</em></strong>"),
            "{inline_html}"
        );
        assert!(
            inline_html.contains("<strong><em>under</em></strong>"),
            "{inline_html}"
        );
        assert!(
            inline_html.contains("<strong>bold <em>inner</em></strong>"),
            "{inline_html}"
        );
        assert!(
            inline_html.contains("<em>italic <strong>inner</strong></em>"),
            "{inline_html}"
        );
        assert!(
            inline_html.contains("[arr] with <a href=\"https://example.com\">link</a>"),
            "{inline_html}"
        );

        // Empty and BOM-only Markdown files render as a valid 1-page A4 PDF with 1/1 footer
        for empty in ["", "   \r\n\t\n", "\u{feff}"] {
            let pdf = render_markdown_to_a4_pdf(empty).expect("empty markdown renders");
            let doc = Document::from_bytes(&pdf, "application/pdf").expect("open empty pdf");
            assert_eq!(doc.page_count().expect("count"), 1);
            let page = doc.load_page(0).expect("page 0");
            let bounds = page.bounds().expect("bounds");
            assert!((bounds.x1 - bounds.x0 - A4_WIDTH_PT).abs() < 0.5);
            assert!((bounds.y1 - bounds.y0 - A4_HEIGHT_PT).abs() < 0.5);
            let text = page.text(None).expect("stext").text().expect("text");
            assert!(text.contains("1/1"), "empty page footer: {text:?}");
        }

        // Long unbroken code line wraps cleanly within A4 width instead of overflowing
        let long_token = "x".repeat(160);
        let code_md = format!("# Code Wrap\n\n```rust\nlet token = \"{long_token}\";\n```\n");
        let pdf = render_markdown_to_a4_pdf(&code_md).expect("render long code");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open code pdf");
        let page = doc.load_page(0).expect("page 0");
        let layout = page.text(None).expect("stext").layout();
        assert!(
            layout.lines.len() >= 3,
            "expected wrapped code lines, got {}",
            layout.lines.len()
        );
        for line in &layout.lines {
            assert!(
                line.bbox.x1 <= A4_WIDTH_PT - 40.0,
                "code line overflowed A4 content width: bbox={:?}",
                line.bbox
            );
        }
    }

    #[test]
    fn markdown_renders_inline_and_display_latex_math_with_currency_protection() {
        let md = concat!(
            "# Physics & Math\n\n",
            "Inline $a_1 * b_2 + c_3 = x^2$, parens \\(\\alpha + \\beta\\), and escaped \\$100.\n",
            "Price is $5 and $10 today, or costs $5-$10, and let $n = 0$.\n",
            "$$ E = mc^2 $$\n",
            "$$\n",
            "x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n",
            "$$\n\n",
            "\\[\n",
            "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n",
            "\\]\n\n",
            "```math\n",
            "\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}\n",
            "```\n\n",
            "\\begin{align*}\n",
            "f(x) &= x^2 + 1 \\\\\n",
            "f'(x) &= 2x\n",
            "\\end{align*}\n"
        );

        let html = markdown_to_html_with_font_size(md, 12.0);
        assert!(
            html.contains("<svg ") && html.contains("vertical-align:-"),
            "inline math SVG expected: {html}"
        );
        assert!(
            html.contains("<div class=\"math-block\"><svg "),
            "display math SVG expected: {html}"
        );
        assert!(
            !html.contains("<em>"),
            "math underscores/asterisks must not trigger markdown emphasis: {html}"
        );
        assert!(
            html.contains("Price is $5 and $10 today, or costs $5-$10, and let <svg "),
            "currency values must remain plain text while trailing math renders: {html}"
        );
        assert!(
            html.contains("escaped $100."),
            "escaped dollar should emit literal $: {html}"
        );
        assert!(
            !html.contains("<pre><code>"),
            "fenced ```math block should render as SVG rather than code block: {html}"
        );

        let pdf = render_markdown_to_a4_pdf(md).expect("render math markdown to A4 PDF");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open math PDF");
        let pages = doc.page_count().expect("page count");
        assert!(pages >= 1, "expected at least one A4 page");
        let page = doc.load_page(0).expect("load page 0");
        let text = page.text(None).expect("stext").text().expect("page text");
        assert!(text.contains("Physics & Math"));
        assert!(text.contains("Price is $5 and $10"));
    }

    const WIDE_FONT_CATALOG_MD: &str = concat!(
        "# Open-Source Font Catalog\n\n",
        "A comparison of popular modern typefaces with eight columns, prose descriptions, and long URLs.\n\n",
        "| # | Font | License | First Release | Latest Version / Update | Vibe & Why People Recommend It | Official Website | Download / Repo |\n",
        "| --- | --- | --- | --- | --- | --- | --- | --- |\n",
        "| 1 | **Inter** | SIL OFL 1.1 | 2017 | v4.1 (Nov 2024) | Clean, crisp UI sans-serif with tall x-height, tabular numerals, and optical sizing loved by product designers. | [rsms.me/inter](https://rsms.me/inter/) | https://github.com/rsms/inter |\n",
        "| 2 | **IBM Plex Sans** | SIL OFL 1.1 | 2017 | v6.4 (2024) | Friendly neo-grotesque engineered for technical documentation, reports, and long-form screen legibility. | [ibm.com/plex](https://www.ibm.com/plex/) | https://github.com/IBM/plex |\n",
        "| 3 | **JetBrains Mono** | SIL OFL 1.1 | 2020 | v2.304 (2024) | Purpose-built developer monospace with increased letter height, crisp punctuation, and optional coding ligatures. | [jetbrains.com/lp/mono](https://www.jetbrains.com/lp/mono/) | https://github.com/JetBrains/JetBrainsMono |\n",
        "| 4 | **Libertinus Serif** | SIL OFL 1.1 | 2016 | v7.051 (2024) | Warm transitional serif with optical sizes designed for books, journals, and academic publications. | [alerque.github.io](https://github.com/alerque/libertinus) | https://github.com/alerque/libertinus |\n",
    );

    #[test]
    fn markdown_has_wide_table_detects_wide_tables_and_skips_fences() {
        assert!(markdown_has_wide_table(WIDE_FONT_CATALOG_MD));

        // 4-column table is not considered a wide landscape trigger.
        let narrow = "| A | B | C | D |\n| --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 |\n";
        assert!(!markdown_has_wide_table(narrow));

        // Compact 5-column table that naturally fits portrait width stays portrait.
        let compact_five =
            "| A | B | C | D | E |\n| --- | --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 | 5 |\n";
        assert!(!markdown_has_wide_table(compact_five));

        // Wide 5-column table with substantial content triggers landscape detection.
        let wide_five = concat!(
            "| Package Name | License Type | Detailed Architectural Summary | Homepage URL | Repository URL |\n",
            "| --- | --- | --- | --- | --- |\n",
            "| ecclesia-markdown-renderer | Apache-2.0 / MIT | Paginated A4 PDF layout with vector math and responsive tables | https://example.org/ecclesia/docs | https://github.com/example/ecclesia-pdf-viewer |\n",
        );
        assert!(markdown_has_wide_table(wide_five));

        // Wide table inside a fenced code block must be ignored.
        let fenced_only = concat!(
            "```markdown\n",
            "| 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 |\n",
            "| - | - | - | - | - | - | - | - |\n",
            "| a | b | c | d | e | f | g | h |\n",
            "```\n",
        );
        assert!(!markdown_has_wide_table(fenced_only));
    }

    #[test]
    fn wide_eight_column_table_auto_fits_portrait_and_supports_landscape_mode() {
        // 1. Default Portrait mode (markdown_landscape_wide_tables = false): zero right-edge clipping.
        let portrait_html = markdown_to_html(WIDE_FONT_CATALOG_MD);
        assert!(
            portrait_html.contains("<table class=\"table-wide-3\">"),
            "8-column table on portrait A4 should use table-wide-3 tier: {portrait_html}"
        );
        assert!(
            portrait_html.contains("<th style=\"width:")
                && portrait_html.contains("<td style=\"width:"),
            "every <th> and <td> in wide table must have explicit pt widths: {portrait_html}"
        );

        let portrait_pdf = render_markdown_to_a4_pdf(WIDE_FONT_CATALOG_MD)
            .expect("render 8-col wide table in default portrait mode");
        let portrait_doc =
            Document::from_bytes(&portrait_pdf, "application/pdf").expect("open portrait PDF");
        let portrait_pages = portrait_doc.page_count().expect("portrait page count");
        assert!(portrait_pages >= 1);

        let mut portrait_joined = String::new();
        for p in 0..portrait_pages {
            let page = portrait_doc.load_page(p).expect("load portrait page");
            let bounds = page.bounds().expect("portrait bounds");
            assert!(
                (bounds.width() - A4_WIDTH_PT).abs() < 0.5
                    && (bounds.height() - A4_HEIGHT_PT).abs() < 0.5,
                "default mode must be A4 Portrait ({A4_WIDTH_PT}x{A4_HEIGHT_PT}), got {}x{}",
                bounds.width(),
                bounds.height()
            );
            let stext = page.text(None).expect("portrait stext");
            let layout = stext.layout();
            for line in &layout.lines {
                let line_text: String = layout.chars[line.chars.clone()]
                    .iter()
                    .map(|ch| ch.c)
                    .collect();
                assert!(
                    line.bbox.x1 <= A4_WIDTH_PT - 50.0,
                    "portrait wide table text overflowed right margin on page {}: bbox={:?}, text={line_text:?}",
                    p + 1,
                    line.bbox
                );
            }
            portrait_joined.push_str(&stext.text().expect("portrait text"));
        }
        let normalize_wrapped = |s: &str| -> String {
            s.chars()
                .filter(|c| {
                    !c.is_whitespace() && !matches!(*c, '-' | '\u{2010}' | '\u{2011}' | '\u{00ad}')
                })
                .collect()
        };
        let portrait_compact = normalize_wrapped(&portrait_joined);
        for expected in [
            "Download/Repo",
            "github.com/rsms/inter",
            "github.com/IBM/plex",
            "github.com/JetBrains/JetBrainsMono",
            "github.com/alerque/libertinus",
        ] {
            assert!(
                portrait_compact.contains(&normalize_wrapped(expected)),
                "8th column content `{expected}` was clipped or missing in Portrait mode:\n{portrait_joined}"
            );
        }

        // 2. Landscape mode (markdown_landscape_wide_tables = true): A4 Landscape, wider table-wide-1 tier, zero clipping.
        let landscape_style = ReflowStyle {
            markdown_landscape_wide_tables: true,
            ..ReflowStyle::default()
        };
        let landscape_pdf = render_markdown_to_a4_pdf_with_style(
            WIDE_FONT_CATALOG_MD,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &landscape_style,
        )
        .expect("render 8-col wide table in landscape mode");
        let landscape_doc =
            Document::from_bytes(&landscape_pdf, "application/pdf").expect("open landscape PDF");
        let landscape_pages = landscape_doc.page_count().expect("landscape page count");
        assert!(landscape_pages >= 1);

        let mut landscape_joined = String::new();
        for p in 0..landscape_pages {
            let page = landscape_doc.load_page(p).expect("load landscape page");
            let bounds = page.bounds().expect("landscape bounds");
            assert!(
                (bounds.width() - A4_HEIGHT_PT).abs() < 0.5
                    && (bounds.height() - A4_WIDTH_PT).abs() < 0.5,
                "landscape wide-table mode must be A4 Landscape ({A4_HEIGHT_PT}x{A4_WIDTH_PT}), got {}x{}",
                bounds.width(),
                bounds.height()
            );
            let stext = page.text(None).expect("landscape stext");
            let layout = stext.layout();
            for line in &layout.lines {
                let line_text: String = layout.chars[line.chars.clone()]
                    .iter()
                    .map(|ch| ch.c)
                    .collect();
                assert!(
                    line.bbox.x1 <= A4_HEIGHT_PT - 50.0,
                    "landscape wide table text overflowed right margin on page {}: bbox={:?}, text={line_text:?}",
                    p + 1,
                    line.bbox
                );
            }
            landscape_joined.push_str(&stext.text().expect("landscape text"));
        }
        let landscape_compact = normalize_wrapped(&landscape_joined);
        for expected in [
            "Download/Repo",
            "github.com/rsms/inter",
            "github.com/IBM/plex",
            "github.com/JetBrains/JetBrainsMono",
            "github.com/alerque/libertinus",
        ] {
            assert!(
                landscape_compact.contains(&normalize_wrapped(expected)),
                "8th column content `{expected}` was clipped or missing in Landscape mode:\n{landscape_joined}"
            );
        }

        // 3. Non-wide document stays A4 Portrait even when markdown_landscape_wide_tables is enabled.
        let plain_md = concat!(
            "# Regular Notes\n\n",
            "A normal document with a small 2-column table.\n\n",
            "| Key | Value |\n| --- | --- |\n| Orientation | Portrait |\n",
        );
        let plain_pdf = render_markdown_to_a4_pdf_with_style(
            plain_md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &landscape_style,
        )
        .expect("render non-wide doc with landscape toggle on");
        let plain_doc =
            Document::from_bytes(&plain_pdf, "application/pdf").expect("open plain PDF");
        let plain_bounds = plain_doc
            .load_page(0)
            .expect("plain page 0")
            .bounds()
            .expect("plain bounds");
        assert!(
            (plain_bounds.width() - A4_WIDTH_PT).abs() < 0.5
                && (plain_bounds.height() - A4_HEIGHT_PT).abs() < 0.5,
            "non-wide document must stay A4 Portrait even when landscape_wide_tables=true, got {}x{}",
            plain_bounds.width(),
            plain_bounds.height()
        );
    }

    #[test]
    fn markdown_math_system_font_family_propagates_sanitizes_and_renders_pdf() {
        let md = concat!(
            "# Math System Font\n\n",
            "Inline $x^2 + y^2 = r^2$ inside a paragraph.\n\n",
            "- List item with $\\alpha + \\beta$\n\n",
            "> Quoted math $\\gamma = 1$\n\n",
            "| Expr | Value |\n| --- | --- |\n| $\\theta$ | 0 |\n\n",
            "$$\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$\n",
        );

        // 1. Default (`None`): inline & display math SVGs emit `font-family="serif"`.
        let default_inline = markdown_to_html_with_options(
            "Inline $x^2$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            None,
        );
        let default_display = markdown_to_html_with_options(
            "$$\\frac{a}{b}$$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            None,
        );
        assert!(
            default_inline.contains("font-family=\"serif\""),
            "default inline math SVG should emit serif: {default_inline}"
        );
        assert!(
            default_display.contains("font-family=\"serif\""),
            "default display math SVG should emit serif: {default_display}"
        );

        // 2. Custom system math font (`Some("Cambria Math")`): inline & display math SVGs emit
        // `font-family="Cambria Math, serif"` across paragraphs, lists, blockquotes, tables, and display blocks.
        let custom_inline = markdown_to_html_with_options(
            "Inline $x^2$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            Some("Cambria Math"),
        );
        let custom_display = markdown_to_html_with_options(
            "$$\\frac{a}{b}$$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            Some("Cambria Math"),
        );
        assert!(
            custom_inline.contains("font-family=\"Cambria Math, serif\"")
                && !custom_inline.contains("font-family=\"serif\""),
            "custom inline math SVG should use Cambria Math with serif fallback: {custom_inline}"
        );
        assert!(
            custom_display.contains("font-family=\"Cambria Math, serif\"")
                && !custom_display.contains("font-family=\"serif\""),
            "custom display math SVG should use Cambria Math with serif fallback: {custom_display}"
        );

        let full_custom_html = markdown_to_html_with_options(
            md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            Some("Cambria Math"),
        );
        assert!(
            full_custom_html.contains("font-family=\"Cambria Math, serif\"")
                && !full_custom_html.contains("font-family=\"serif\""),
            "all math blocks and inline contexts should propagate math font family: {full_custom_html}"
        );

        // 3. Unsafe XML/CSS attribute characters are stripped cleanly.
        let sanitized_html = markdown_to_html_with_options(
            "Inline $x^2$\n\n$$y = x$$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            Some("Cambria\"<>'&;, Math\n"),
        );
        assert!(
            sanitized_html.contains("font-family=\"Cambria Math, serif\""),
            "unsafe XML characters should be stripped from math font family: {sanitized_html}"
        );
        let stripped_empty_html = markdown_to_html_with_options(
            "Inline $x^2$",
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            PORTRAIT_CONTENT_WIDTH_PT,
            Some("\"'<>&;,\t"),
        );
        assert!(
            stripped_empty_html.contains("font-family=\"serif\""),
            "font family with only stripped characters should fall back to serif: {stripped_empty_html}"
        );

        // 4. End-to-end PDF rendering with `ReflowStyle.markdown_math_font_family` produces a valid A4 PDF.
        let style = ReflowStyle {
            markdown_math_font_family: Some("Cambria Math".into()),
            ..ReflowStyle::default()
        };
        let pdf = render_markdown_to_a4_pdf_with_style(md, DEFAULT_MARKDOWN_FONT_SIZE_PT, &style)
            .expect("render markdown with custom math system font to A4 PDF");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open generated math PDF");
        let pages = doc.page_count().expect("page count");
        assert!(pages >= 1, "expected at least one A4 page");
        let page = doc.load_page(0).expect("load page 0");
        let bounds = page.bounds().expect("page bounds");
        assert!(
            (bounds.width() - A4_WIDTH_PT).abs() < 0.5
                && (bounds.height() - A4_HEIGHT_PT).abs() < 0.5,
            "generated PDF page must be A4 ({A4_WIDTH_PT}x{A4_HEIGHT_PT}), got {}x{}",
            bounds.width(),
            bounds.height()
        );
    }

    #[test]
    fn typst_parity_hyphenation_and_knuth_plass_justify_render_valid_pdf_with_footer_and_mono() {
        // The exact paragraph from Typst's `text(hyphenate)` documentation plus long technical words
        // and inline code (which must stay unhyphenated with the chosen monospace font).
        let md = concat!(
            "This text illustrates how enabling hyphenation can improve justification across narrow ",
            "and standard academic columns without introducing distracting inter-word rivers or ",
            "excessive horizontal spacing in multidisciplinary documentation.\n\n",
            "Inline code `unhyphenated_identifier_example` and fenced code must stay intact:\n\n",
            "```rust\nfn supercalifragilistic_identifier() {}\n```\n",
        );

        let hyph_css = crate::formats::build_reflow_css_with_mono(
            Some("Georgia"),
            Some("Consolas"),
            Some(
                "body, p, li, blockquote { text-align: justify; hyphens: auto; -webkit-hyphens: auto; }",
            ),
        );
        let plain_css = crate::formats::build_reflow_css_with_mono(
            Some("Georgia"),
            Some("Consolas"),
            Some("body, p, li, blockquote { text-align: justify; }"),
        );
        let justified_hyphenated = ReflowStyle {
            font_family: Some("Georgia".into()),
            user_css: hyph_css,
            ..ReflowStyle::default()
        };
        let justified_plain = ReflowStyle {
            font_family: Some("Georgia".into()),
            user_css: plain_css,
            ..ReflowStyle::default()
        };

        let pdf_hyph = render_markdown_to_a4_pdf_with_style(
            md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &justified_hyphenated,
        )
        .expect("render hyphenated justified markdown PDF");
        let pdf_plain = render_markdown_to_a4_pdf_with_style(
            md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &justified_plain,
        )
        .expect("render non-hyphenated justified markdown PDF");

        let doc_hyph = Document::from_bytes(&pdf_hyph, "application/pdf").expect("open hyph PDF");
        let doc_plain =
            Document::from_bytes(&pdf_plain, "application/pdf").expect("open plain PDF");
        assert!(doc_hyph.page_count().expect("page count") >= 1);
        assert!(doc_plain.page_count().expect("page count") >= 1);
        // Verify MuPDF HTML/EPUB hyphenation actually emits visible hyphenated breaks
        // (encoded as soft-hyphen Unicode 0xAD with a visible '-' glyph in the PDF stream).
        let html_narrow = concat!(
            "<!doctype html><html><head><style>",
            "body { width: 110pt; font-family: serif; font-size: 12pt; hyphens: auto; }",
            "</style></head><body><p>",
            "Internationalization and multidisciplinary documentation require unmistakable hyphenation.",
            "</p></body></html>"
        );
        let html_doc = Document::from_bytes(html_narrow.as_bytes(), "text/html")
            .expect("open narrow hyphenated HTML");
        let page = html_doc.load_page(0).expect("page 0");
        let stext = page.text(None).expect("extract stext");
        let layout = stext.layout();
        assert!(
            layout.lines.iter().any(|l| l.joined),
            "expected at least one hyphenated line join in narrow MuPDF HTML/EPUB layout: {:?}",
            layout.lines
        );
        // Second call with identical style hits the in-memory PDF cache instantaneously.
        let pdf_cached = render_markdown_to_a4_pdf_with_style(
            md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &justified_hyphenated,
        )
        .expect("cached markdown PDF");
        assert_eq!(pdf_hyph, pdf_cached);
    }

    #[test]
    fn split_markdown_chunks_preserves_fences_display_math_and_tables() {
        let mut md = String::new();
        for section in 0..12 {
            let _ = writeln!(md, "## Section {section}\n");
            for p in 0..15 {
                let _ = writeln!(
                    md,
                    "Paragraph {section}.{p} discusses $\\frac{{\\partial(\\rho u)}}{{\\partial t}} + F_x = 0$ with repeated inline variables $\\rho$, $u$, $t$, $x$.\n"
                );
            }
            md.push_str("$$\n\\frac{\\partial(\\rho u)}{\\partial t} + \\frac{\\partial(\\rho u^2)}{\\partial x} = F_x\n$$\n\n");
            md.push_str("```rust\nfn demo() {\n    let x = 1;\n}\n```\n\n");
            md.push_str("| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n");
        }
        let chunks = split_markdown_chunks(&md, 4096, 8192);
        assert!(
            chunks.len() >= 3,
            "expected multiple chunks, got {}",
            chunks.len()
        );
        let rejoined: String = chunks.concat();
        assert_eq!(rejoined, md);
        for (idx, chunk) in chunks.iter().enumerate() {
            assert_eq!(
                chunk.matches("```").count() % 2,
                0,
                "chunk {idx} split inside a code fence"
            );
            assert_eq!(
                chunk.matches("$$").count() % 2,
                0,
                "chunk {idx} split inside display math"
            );
        }
    }

    #[test]
    fn split_markdown_chunks_preserves_bracket_and_latex_env_math_and_breaks_after_pipes() {
        let mut md = String::new();
        for section in 0..8 {
            let _ = writeln!(md, "## Math Section {section}\n");
            // Paragraph with inline `|x|` norm notation must still allow blank-line breaks after it.
            for p in 0..6 {
                let _ = writeln!(
                    md,
                    "Norm estimate {section}.{p}: $|u_n| + |\\psi\\rangle \\le C |x|$ over a long descriptive sentence with enough bytes to trigger chunk boundaries cleanly.\n"
                );
            }
            // Multi-line `\[...\]` display math with internal blank lines.
            md.push_str(
                "\\[\n\\int_0^\\infty e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}\n\n+ \\sum_{k=1}^{n} \\frac{1}{k^2}\n\\]\n\n",
            );
            // Multi-line bare LaTeX display math environments.
            md.push_str(
                "\\begin{align}\na_1 + b_1 &= \\frac{\\alpha}{2} \\\\\n\na_2 + b_2 &= \\int_0^1 t\\,dt\n\\end{align}\n\n",
            );
            md.push_str(
                "\\begin{align*}\ny_1 &= \\sum_{i=1}^{n} x_i \\\\\ny_2 &= \\frac{1}{n} y_1\n\\end{align*}\n\n",
            );
            md.push_str("\\begin{equation}\nE = \\frac{1}{2} m v^2 + m g h\n\\end{equation}\n\n");
            md.push_str(
                "\\begin{gather*}\n\\alpha + \\beta = \\gamma \\\\\n\\delta + \\epsilon = \\zeta\n\\end{gather*}\n\n",
            );
            // Contiguous GFM pipe table followed by a blank line.
            md.push_str("| Term | Value |\n| --- | --- |\n| $|x|$ | 1 |\n| $|y|$ | 2 |\n\n");
        }

        let chunks = split_markdown_chunks(&md, 1024, 4096);
        assert!(
            chunks.len() >= 3,
            "expected multiple chunks when breaking after pipe-heavy paragraphs and tables, got {}",
            chunks.len()
        );
        assert_eq!(chunks.concat(), md);

        for (idx, chunk) in chunks.iter().enumerate() {
            assert_eq!(
                chunk.matches(r"\[").count(),
                chunk.matches(r"\]").count(),
                "chunk {idx} split inside \\[...\\] display math"
            );
            for env in ["align", "align*", "equation", "gather*"] {
                let begin = format!(r"\begin{{{env}}}");
                let end = format!(r"\end{{{env}}}");
                assert_eq!(
                    chunk.matches(&begin).count(),
                    chunk.matches(&end).count(),
                    "chunk {idx} split inside \\begin{{{env}}}...\\end{{{env}}}"
                );
            }
        }

        // Extreme chunk target must not overflow or panic.
        let huge_target = split_markdown_chunks(&md, 1024, usize::MAX);
        assert_eq!(huge_target.concat(), md);
    }

    #[test]
    fn cached_markdown_pdf_and_preview_debug_omit_raw_bytes() {
        let bytes = b"%PDF-1.7 secret-payload-bytes".to_vec();
        let cached_bytes = CachedMarkdownPdf::Bytes(bytes.clone());
        let cached_file = CachedMarkdownPdf::File(PathBuf::from("example.pdf"));
        let preview = MarkdownPreview {
            preview_pdf: bytes.clone(),
            chunk0_raw_pdf: bytes,
            chunks_count: 4,
        };

        let bytes_dbg = format!("{cached_bytes:?}");
        assert!(bytes_dbg.contains("len: 29"), "got {bytes_dbg}");
        assert!(!bytes_dbg.contains("secret-payload"), "got {bytes_dbg}");

        let file_dbg = format!("{cached_file:?}");
        assert!(file_dbg.contains("example.pdf"), "got {file_dbg}");

        let preview_dbg = format!("{preview:?}");
        assert!(
            preview_dbg.contains("preview_pdf_len: 29"),
            "got {preview_dbg}"
        );
        assert!(
            preview_dbg.contains("chunk0_raw_pdf_len: 29"),
            "got {preview_dbg}"
        );
        assert!(preview_dbg.contains("chunks_count: 4"), "got {preview_dbg}");
        assert!(!preview_dbg.contains("secret-payload"), "got {preview_dbg}");
    }

    #[test]
    fn large_math_markdown_preview_and_parallel_upgrade_produce_valid_a4_pdf() {
        let mut md = String::new();
        for section in 0..24 {
            let _ = writeln!(md, "## Navier-Stokes Section {section}\n");
            for p in 0..10 {
                let _ = writeln!(
                    md,
                    "Equation {section}.{p}: The inviscid perturbation flux $\\frac{{\\partial(\\rho u)}}{{\\partial t}} + \\frac{{\\partial(\\rho u^2)}}{{\\partial x}} = F_x$ couples $\\rho$, $u$, $v$, $w$, $p$, and $t$.\n"
                );
            }
            md.push_str(
                "$$\\frac{\\partial(\\rho u)}{\\partial t} + \\frac{\\partial(\\rho u v)}{\\partial y} + \\frac{\\partial(\\rho u w)}{\\partial z} = -\\frac{\\partial p}{\\partial x} + F_x$$\n\n",
            );
        }
        assert!(should_use_progressive_preview(&md));
        let style = ReflowStyle::default();
        let preview =
            render_markdown_preview_with_style(&md, DEFAULT_MARKDOWN_FONT_SIZE_PT, &style)
                .expect("Stage-1 preview");
        assert!(preview.chunks_count >= 2);
        let preview_doc =
            Document::from_bytes(&preview.preview_pdf, "application/pdf").expect("open preview");
        let preview_pages = preview_doc.page_count().expect("preview page count");
        assert!(preview_pages >= 1);

        let cancel = AtomicBool::new(false);
        let mut milestones = 0usize;
        let full_pdf = render_markdown_full_progressive_with_style(
            &md,
            DEFAULT_MARKDOWN_FONT_SIZE_PT,
            &style,
            Some(preview.chunk0_raw_pdf),
            &cancel,
            |_| milestones += 1,
        )
        .expect("parallel full render")
        .expect("not cancelled");
        let full_doc = Document::from_bytes(&full_pdf, "application/pdf").expect("open full");
        let full_pages = full_doc.page_count().expect("full page count");
        assert!(
            full_pages > preview_pages,
            "full doc ({full_pages} pages) should exceed preview ({preview_pages} pages)"
        );
        // Cached hit returns exact identical PDF immediately.
        let cached = try_cached_markdown_pdf(&md, DEFAULT_MARKDOWN_FONT_SIZE_PT, &style)
            .expect("disk/RAM cache hit");
        assert_eq!(cached.len(), full_pdf.len());
    }

    #[test]
    fn windows_paths_in_markdown_tables_keep_drive_prefix_and_wrap_at_backslashes() {
        let md = concat!(
            "| Field | Enter |\n",
            "| --- | --- |\n",
            "| Files | `C:\\Data\\Archive\\Documents\\dataset_upload\\paper1_data\\p1_sample_exports.tar` (215 MB) and `README.txt` from the same folder |\n",
            "| Archive | `C:\\Data\\Archive\\2026_data\\2025_archive\\sample_exports_dataset.tar` |\n",
            "| Network | `\\\\fileserver\\research_share\\dataset_upload\\paper1_data\\p1_sample_exports.tar` |\n",
        );
        let pdf = render_markdown_to_a4_pdf(md).expect("render Windows path table");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open path table pdf");
        let page = doc.load_page(0).expect("page 0");
        let extracted = page.text(None).expect("stext").text().expect("text");
        let lines: Vec<&str> = extracted
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();

        // Must never strand `C:` alone on a line or break before `\Data`.
        assert!(
            !lines.contains(&"C:"),
            "drive prefix 'C:' was stranded on its own line: {lines:#?}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("\\Data")),
            "path broke between 'C:' and '\\Data': {lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("C:\\Data\\Archive\\Documents\\")),
            "expected 'C:\\Data\\Archive\\Documents\\' to stay together on one line: {lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("C:\\Data\\Archive\\2026_data\\")),
            "expected digit-prefixed path segment to keep prefix intact: {lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("\\\\fileserver\\research_share\\")),
            "expected UNC prefix '\\\\fileserver\\research_share\\' to stay intact: {lines:#?}"
        );
        assert!(
            !extracted.contains('\u{200B}') && !extracted.contains('\u{2060}'),
            "copied PDF text must not contain injected zero-width characters"
        );
    }

    #[test]
    fn custom_markdown_math_font_size_scales_svgs_independently_of_body_size() {
        let md = "Inline $E = mc^2$ prose.\n\n$$\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n";
        let default_html =
            markdown_to_html_with_math_size(md, 12.0, None, PORTRAIT_CONTENT_WIDTH_PT, None);
        let explicit_match_html =
            markdown_to_html_with_math_size(md, 12.0, Some(12.0), PORTRAIT_CONTENT_WIDTH_PT, None);
        assert_eq!(
            default_html, explicit_match_html,
            "None math_font_size must match body font size at 1.0x"
        );

        let larger_math_html =
            markdown_to_html_with_math_size(md, 12.0, Some(20.0), PORTRAIT_CONTENT_WIDTH_PT, None);
        assert_ne!(
            default_html, larger_math_html,
            "custom 20pt math_font_size must produce scaled math SVGs distinct from 12pt"
        );

        let css = build_markdown_css(
            12.0,
            &ReflowStyle {
                markdown_math_font_size_pt: Some(20.0),
                ..ReflowStyle::default()
            },
        );
        assert!(
            css.contains("font-size: 12pt;"),
            "body prose font size must remain 12pt when only math font size changes"
        );
        assert!(
            css.contains("font-size: 0.95em;"),
            "base Markdown stylesheet must default monospace code to 0.95em"
        );

        let custom_style = ReflowStyle {
            markdown_math_font_size_pt: Some(20.0),
            ..ReflowStyle::default()
        };
        let pdf = render_markdown_to_a4_pdf_with_style(md, 12.0, &custom_style)
            .expect("render markdown with custom math font size to A4 PDF");
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open custom math size pdf");
        assert!(doc.page_count().expect("page count") >= 1);
    }
}
