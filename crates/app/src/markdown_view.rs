//! Native virtualized Markdown reader and rope-backed editor powered by NSH's `TextView`
//! (with RaTeX pure-Rust KaTeX Direct2D vector math outlines) and `Editor`.
//!
//! Markdown files open directly in memory without converting to PDF first: the document is
//! split into clean top-level ~6 KB sections and mounted inside a `virtual_list` so even
//! multi-megabyte scientific files with tens of thousands of equations open in milliseconds
//! and scroll at native frame rates. `ecclesia_core::markdown_pdf` is repurposed for on-demand
//! A4 PDF export and printing.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ecclesia_core::darkmode::themes::{contrast as wcag_contrast, is_dark as rgb_is_dark};
use ecclesia_core::document::DiskVersion;
use ecclesia_core::markdown_pdf::{is_markdown_path, render_markdown_to_a4_pdf_with_style};
use nsh_base::text_view::{
    Block, CodeBlock, ColumnAlign, CustomNode, Inline, ParseContext, PartStyle, mdast,
};
use nsh_base::{
    CodeHighlighter, Editor, EditorApi, MarkdownPlugin, MarkdownPlugins, PopoverEvent, SliderValue,
    TextViewLinks, TextViewMath, TextViewPart, TextViewParts, TextViewStyles, alert_dialog, button,
    editor, h_resizable, input, popover, resizable_panel, slider, text_view, theme,
};
use nsh_core::LineHeight;
use nsh_core::element::desktop::on_app_quit;
use nsh_core::element::{Style, StyleRefinement};
use nsh_core::file_dialog::FileFilter;
use nsh_core::prelude::*;

use crate::commands::MarkdownCommand;
use crate::list_dialog::{DialogPlacement, dismissible_dialog};
use crate::markdown_code::{
    CodeLanguage, MARKDOWN_CODE_STYLE, MARKDOWN_PYGMENTS_PATH, PygmentsStyle, PygmentsToken,
    TableAlign, TableCopyFormat, builtin_languages, cached_pygments_languages, filter_languages,
    format_markdown_table, highlight_pygments_blocking, highlight_sync_fast,
    load_pygments_languages, merge_languages, resolve_display_name,
};
use crate::markdown_math_render::{MarkdownMathContext, render_markdown_math};
use crate::reading::{
    MARKDOWN_EDITOR_FONT_FAMILY, MARKDOWN_HYPHENATE, MARKDOWN_JUSTIFY_DOCUMENT,
    MARKDOWN_JUSTIFY_PARAGRAPHS, MARKDOWN_JUSTIFY_TABLES, MARKDOWN_LANDSCAPE_WIDE_TABLES,
    MARKDOWN_MATH_FONT_SIZE, MARKDOWN_PREVIEW_FONT_FAMILY, MAX_MARKDOWN_WIDTH_PERCENT,
    MIN_MARKDOWN_WIDTH_PERCENT, REFLOW_FONT_FAMILY, REFLOW_MONO_FONT_FAMILY, REFLOW_MONO_FONT_SIZE,
    Reading, clamp_markdown_width_percent, clamp_math_font_size, clamp_mono_font_size, parse_hex,
    resolve_editor_font_size_pt, resolve_markdown_font_size_pt,
};
use crate::settings_window::{SLIDER_RANGE, SLIDER_THUMB, SLIDER_TRACK};
use crate::shell::app_menu::{check_mark, dropdown_arrow};
use crate::tabs::TabState;

/// Target byte size per virtualized Markdown section (~6 KB keeps each mounted `TextView`
/// row fast to parse and measure while never splitting inside fences, math blocks, or tables).
const VIRTUAL_CHUNK_BYTES: usize = 6 * 1024;

/// File size above which Markdown opens in demand-paged disk-backed Read mode instead of loading
/// the entire file into RAM.
const DISK_BACKED_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum Markdown file size allowed into the live in-memory rope `Editor` (`Edit` / `Split`).
/// Larger files stay in fast disk-backed Read mode so the editor never freezes or spikes RAM.
const MAX_IN_MEMORY_EDIT_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum raw chunk slices kept in a disk-backed Markdown file's LRU cache (~192 KB).
const DISK_CHUNK_LRU_CAP: usize = 32;

/// Maximum prepared (normalized / hyphenated) visible chunks kept in the reader's per-pane LRU.
const RENDER_CHUNK_LRU_CAP: usize = 48;

/// Initial Stage-1 prefix size scanned before showing the first screen of a huge (`> 2 MB`)
/// Markdown file (~40-60 chunks = 100+ screens rendered in < 10 ms while Stage 2 indexes the rest).
const STREAMING_PREFIX_BYTES: u64 = 256 * 1024;

/// Raw I/O buffer size used by the single-pass byte-level streaming chunk scanner.
const STREAMING_READ_BUF_BYTES: usize = 256 * 1024;

/// Size above which Split-mode live preview re-chunking and line/word stats are debounced to keep
/// typing zero-lag.
const LIVE_PREVIEW_DEBOUNCE_THRESHOLD: usize = 32 * 1024;

/// Debounce interval for live preview re-chunking and stats on large Markdown files.
const LIVE_PREVIEW_DEBOUNCE: Duration = Duration::from_millis(220);

/// Leading bytes probed before choosing demand-paged disk-backed streaming on large (`> 2 MB`)
/// Markdown files so non-UTF-8 or binary files never bypass encoding protection.
const ENCODING_PROBE_BYTES: usize = 8 * 1024;

/// Exact Windows-1252 / Latin-1 mapping table for high bytes `0x80..=0xFF`.
///
/// The five undefined CP1252 positions (`0x81`, `0x8D`, `0x8F`, `0x90`, `0x9D`) follow the WHATWG
/// encoding standard and map to their ISO-8859-1 C1 code points.
const CP1252_HIGH_BYTES: [char; 128] = [
    // 0x80..=0x8F
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    // 0x90..=0x9F
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    // 0xA0..=0xAF
    '\u{00A0}', '\u{00A1}', '\u{00A2}', '\u{00A3}', '\u{00A4}', '\u{00A5}', '\u{00A6}', '\u{00A7}',
    '\u{00A8}', '\u{00A9}', '\u{00AA}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{00AF}',
    // 0xB0..=0xBF
    '\u{00B0}', '\u{00B1}', '\u{00B2}', '\u{00B3}', '\u{00B4}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{00B8}', '\u{00B9}', '\u{00BA}', '\u{00BB}', '\u{00BC}', '\u{00BD}', '\u{00BE}', '\u{00BF}',
    // 0xC0..=0xCF
    '\u{00C0}', '\u{00C1}', '\u{00C2}', '\u{00C3}', '\u{00C4}', '\u{00C5}', '\u{00C6}', '\u{00C7}',
    '\u{00C8}', '\u{00C9}', '\u{00CA}', '\u{00CB}', '\u{00CC}', '\u{00CD}', '\u{00CE}', '\u{00CF}',
    // 0xD0..=0xDF
    '\u{00D0}', '\u{00D1}', '\u{00D2}', '\u{00D3}', '\u{00D4}', '\u{00D5}', '\u{00D6}', '\u{00D7}',
    '\u{00D8}', '\u{00D9}', '\u{00DA}', '\u{00DB}', '\u{00DC}', '\u{00DD}', '\u{00DE}', '\u{00DF}',
    // 0xE0..=0xEF
    '\u{00E0}', '\u{00E1}', '\u{00E2}', '\u{00E3}', '\u{00E4}', '\u{00E5}', '\u{00E6}', '\u{00E7}',
    '\u{00E8}', '\u{00E9}', '\u{00EA}', '\u{00EB}', '\u{00EC}', '\u{00ED}', '\u{00EE}', '\u{00EF}',
    // 0xF0..=0xFF
    '\u{00F0}', '\u{00F1}', '\u{00F2}', '\u{00F3}', '\u{00F4}', '\u{00F5}', '\u{00F6}', '\u{00F7}',
    '\u{00F8}', '\u{00F9}', '\u{00FA}', '\u{00FB}', '\u{00FC}', '\u{00FD}', '\u{00FE}', '\u{00FF}',
];

/// Non-UTF-8 text encoding decoded losslessly for read-only viewing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegacyEncoding {
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl LegacyEncoding {
    /// Localization key for the read-only notice shown for this legacy encoding.
    const fn notice_key(self) -> &'static str {
        match self {
            Self::Utf16Le | Self::Utf16Be => "markdown.encoding.utf16_read_only",
            Self::Windows1252 => "markdown.encoding.legacy_read_only",
        }
    }
}

/// Reason raw bytes cannot be opened as Markdown text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinaryReason {
    /// Contains NUL bytes without a UTF-16 BOM.
    BinaryFile,
    /// Starts with a UTF-16 BOM but has an odd byte length.
    InvalidUtf16,
    /// UTF-16 file exceeds the in-memory decoding cap.
    Utf16TooLarge,
}

impl BinaryReason {
    /// Localization key for the error banner shown for this failure.
    const fn error_key(self) -> &'static str {
        match self {
            Self::BinaryFile => "markdown.error.binary_file",
            Self::InvalidUtf16 => "markdown.error.invalid_utf16",
            Self::Utf16TooLarge => "markdown.error.utf16_too_large",
        }
    }
}

/// UTF-8 Byte Order Mark (`U+FEFF`).
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Result of decoding raw Markdown file bytes into text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DecodedMarkdown {
    /// Valid UTF-8 (with any leading UTF-8 BOM stripped and tracked); safe to edit and save in place.
    Utf8 { text: String, has_bom: bool },
    /// Decoded from UTF-16 or Windows-1252 / Latin-1; must remain strictly read-only.
    ReadOnlyLegacy {
        text: String,
        encoding: LegacyEncoding,
    },
    /// Binary or malformed byte stream; must stay locked read-only with a load error.
    BinaryOrUnreadable(BinaryReason),
}

/// Byte order used when decoding UTF-16 code units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Utf16Endian {
    Little,
    Big,
}

/// Result of probing the first 8 KiB of a large (`> 2 MB`) Markdown file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeEncoding {
    Utf8,
    Legacy(LegacyEncoding),
    Binary(BinaryReason),
}

/// Byte encoding used by demand-paged [`DiskBackedMarkdown`] chunk reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskEncoding {
    Utf8,
    Windows1252,
}

fn decode_utf16_bytes(payload: &[u8], endian: Utf16Endian) -> Result<String, BinaryReason> {
    if !payload.len().is_multiple_of(2) {
        return Err(BinaryReason::InvalidUtf16);
    }
    let units = payload.as_chunks::<2>().0.iter().map(|&pair| match endian {
        Utf16Endian::Little => u16::from_le_bytes(pair),
        Utf16Endian::Big => u16::from_be_bytes(pair),
    });
    let mut out = String::with_capacity(payload.len() / 2);
    for decoded in char::decode_utf16(units) {
        match decoded {
            Ok('\0') => return Err(BinaryReason::BinaryFile),
            Ok(ch) => out.push(ch),
            Err(_) => out.push(char::REPLACEMENT_CHARACTER),
        }
    }
    Ok(out)
}

fn decode_windows_1252(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(char::from(b));
        } else {
            out.push(CP1252_HIGH_BYTES[usize::from(b - 0x80)]);
        }
    }
    out
}

/// Pure-Rust decoder for raw Markdown bytes that handles BOMs, UTF-8, UTF-16 LE/BE, binary NUL
/// detection, and Windows-1252 / Latin-1 read-only fallback without losing source text.
fn decode_markdown_bytes(bytes: &[u8]) -> DecodedMarkdown {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM) {
        if rest.contains(&0x00) {
            return DecodedMarkdown::BinaryOrUnreadable(BinaryReason::BinaryFile);
        }
        return match std::str::from_utf8(rest) {
            Ok(s) => DecodedMarkdown::Utf8 {
                text: s.to_owned(),
                has_bom: true,
            },
            Err(_) => DecodedMarkdown::ReadOnlyLegacy {
                text: decode_windows_1252(rest),
                encoding: LegacyEncoding::Windows1252,
            },
        };
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return match decode_utf16_bytes(rest, Utf16Endian::Little) {
            Ok(text) => DecodedMarkdown::ReadOnlyLegacy {
                text,
                encoding: LegacyEncoding::Utf16Le,
            },
            Err(reason) => DecodedMarkdown::BinaryOrUnreadable(reason),
        };
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return match decode_utf16_bytes(rest, Utf16Endian::Big) {
            Ok(text) => DecodedMarkdown::ReadOnlyLegacy {
                text,
                encoding: LegacyEncoding::Utf16Be,
            },
            Err(reason) => DecodedMarkdown::BinaryOrUnreadable(reason),
        };
    }
    if bytes.contains(&0x00) {
        return DecodedMarkdown::BinaryOrUnreadable(BinaryReason::BinaryFile);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => DecodedMarkdown::Utf8 {
            text: s.to_owned(),
            has_bom: false,
        },
        Err(_) => DecodedMarkdown::ReadOnlyLegacy {
            text: decode_windows_1252(bytes),
            encoding: LegacyEncoding::Windows1252,
        },
    }
}

/// Encodes `content` as UTF-8 bytes, prepending the UTF-8 BOM when `preserve_bom` is `true`
/// unless `content` already starts with `U+FEFF`.
fn encode_markdown_bytes(content: &str, preserve_bom: bool) -> Vec<u8> {
    if preserve_bom && !content.starts_with('\u{feff}') {
        let mut out = Vec::with_capacity(UTF8_BOM.len() + content.len());
        out.extend_from_slice(UTF8_BOM);
        out.extend_from_slice(content.as_bytes());
        out
    } else {
        content.as_bytes().to_vec()
    }
}

fn is_valid_utf8_prefix(slice: &[u8], reached_eof: bool) -> bool {
    match std::str::from_utf8(slice) {
        Ok(_) => true,
        Err(err) => !reached_eof && err.error_len().is_none(),
    }
}

fn probe_markdown_prefix(prefix: &[u8], reached_eof: bool) -> ProbeEncoding {
    if let Some(rest) = prefix.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        if rest.contains(&0x00) {
            return ProbeEncoding::Binary(BinaryReason::BinaryFile);
        }
        return if is_valid_utf8_prefix(rest, reached_eof) {
            ProbeEncoding::Utf8
        } else {
            ProbeEncoding::Legacy(LegacyEncoding::Windows1252)
        };
    }
    if prefix.starts_with(&[0xFF, 0xFE, 0x00, 0x00])
        || prefix.starts_with(&[0x00, 0x00, 0xFE, 0xFF])
    {
        return ProbeEncoding::Binary(BinaryReason::BinaryFile);
    }
    if prefix.starts_with(&[0xFF, 0xFE]) {
        return ProbeEncoding::Legacy(LegacyEncoding::Utf16Le);
    }
    if prefix.starts_with(&[0xFE, 0xFF]) {
        return ProbeEncoding::Legacy(LegacyEncoding::Utf16Be);
    }
    if prefix.contains(&0x00) {
        return ProbeEncoding::Binary(BinaryReason::BinaryFile);
    }
    if is_valid_utf8_prefix(prefix, reached_eof) {
        ProbeEncoding::Utf8
    } else {
        ProbeEncoding::Legacy(LegacyEncoding::Windows1252)
    }
}

fn probe_markdown_file(path: &Path, file_len: u64) -> io::Result<ProbeEncoding> {
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0u8; ENCODING_PROBE_BYTES];
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    let reached_eof = (filled as u64) >= file_len;
    Ok(probe_markdown_prefix(&buf[..filled], reached_eof))
}

fn read_markdown_text_for_export(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    match decode_markdown_bytes(&bytes) {
        DecodedMarkdown::Utf8 { text, .. } | DecodedMarkdown::ReadOnlyLegacy { text, .. } => {
            Ok(text)
        }
        DecodedMarkdown::BinaryOrUnreadable(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file is binary or not valid text",
        )),
    }
}

struct DiskMarkdownIo {
    file: Option<fs::File>,
    /// Bounded LRU of raw chunk slices (`(start, end) -> SharedString`).
    cache: Vec<((u64, u64), SharedString)>,
}

/// Demand-paged backing store for large (`> 2 MB`) Markdown files in Read mode.
struct DiskBackedMarkdown {
    path: PathBuf,
    file_len: u64,
    encoding: DiskEncoding,
    io: Mutex<DiskMarkdownIo>,
}

impl DiskBackedMarkdown {
    #[cfg(test)]
    fn new(path: PathBuf, file_len: u64) -> Self {
        Self::with_encoding(path, file_len, DiskEncoding::Utf8)
    }

    fn with_encoding(path: PathBuf, file_len: u64, encoding: DiskEncoding) -> Self {
        Self {
            path,
            file_len,
            encoding,
            io: Mutex::new(DiskMarkdownIo {
                file: None,
                cache: Vec::new(),
            }),
        }
    }

    fn read_range(&self, range: Range<u64>) -> SharedString {
        if range.end <= range.start {
            return SharedString::default();
        }
        let key = (range.start, range.end);
        let Ok(mut guard) = self.io.lock() else {
            return SharedString::default();
        };
        if let Some(pos) = guard.cache.iter().position(|(k, _)| *k == key) {
            let entry = guard.cache.remove(pos);
            let text = entry.1.clone();
            guard.cache.push(entry);
            return text;
        }
        let len = usize::try_from(range.end - range.start).unwrap_or(0);
        if len == 0 {
            return SharedString::default();
        }
        if guard.file.is_none() {
            match fs::File::open(&self.path) {
                Ok(f) => guard.file = Some(f),
                Err(err) => {
                    log::warn!("markdown: cannot open {}: {err}", self.path.display());
                    return SharedString::default();
                }
            }
        }
        let mut buf = vec![0u8; len];
        let read_ok = guard.file.as_mut().is_some_and(|file| {
            file.seek(SeekFrom::Start(range.start)).is_ok() && file.read_exact(&mut buf).is_ok()
        });
        if !read_ok {
            guard.file = None;
            return SharedString::default();
        }
        let text = match self.encoding {
            DiskEncoding::Utf8 => match String::from_utf8(buf) {
                Ok(s) => SharedString::from(s),
                Err(err) => SharedString::from(decode_windows_1252(err.as_bytes())),
            },
            DiskEncoding::Windows1252 => SharedString::from(decode_windows_1252(&buf)),
        };
        if guard.cache.len() >= DISK_CHUNK_LRU_CAP {
            guard.cache.remove(0);
        }
        guard.cache.push((key, text.clone()));
        text
    }
}

/// Backing storage for an open Markdown document.
#[derive(Clone, Default)]
enum MarkdownBacking {
    #[default]
    Empty,
    InMemory(SharedString),
    DiskBacked(Arc<DiskBackedMarkdown>),
}

impl PartialEq for MarkdownBacking {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Empty, Self::Empty) => true,
            (Self::InMemory(a), Self::InMemory(b)) => shared_str_eq(a, b),
            (Self::DiskBacked(a), Self::DiskBacked(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl MarkdownBacking {
    fn prepare_chunk(&self, range: Range<u64>, hyphenate: bool) -> Option<SharedString> {
        match self {
            Self::Empty => None,
            Self::InMemory(src) => {
                let start = usize::try_from(range.start).ok()?;
                let end = usize::try_from(range.end).ok()?;
                let slice = src.as_str().get(start..end)?;
                Some(prepare_markdown_chunk(slice, hyphenate))
            }
            Self::DiskBacked(disk) => {
                let raw = disk.read_range(range);
                if !hyphenate && !raw.contains("\\begin{") {
                    Some(raw)
                } else {
                    Some(prepare_markdown_chunk(raw.as_str(), hyphenate))
                }
            }
        }
    }

    fn is_disk_backed(&self) -> bool {
        matches!(self, Self::DiskBacked(_))
    }

    fn disk_backing(&self) -> Option<Arc<DiskBackedMarkdown>> {
        match self {
            Self::DiskBacked(disk) => Some(Arc::clone(disk)),
            Self::Empty | Self::InMemory(_) => None,
        }
    }
}

/// Bounded per-reader cache of visible prepared (normalized + optional hyphenation) chunks.
#[derive(Default)]
struct RenderChunkCache {
    doc_gen: u64,
    hyphenate: bool,
    entries: Vec<(usize, SharedString)>,
}

impl RenderChunkCache {
    fn get_or_prepare(
        &mut self,
        doc_gen: u64,
        hyphenate: bool,
        chunk_idx: usize,
        prepare: impl FnOnce() -> Option<SharedString>,
    ) -> Option<SharedString> {
        if self.doc_gen != doc_gen || self.hyphenate != hyphenate {
            self.entries.clear();
            self.doc_gen = doc_gen;
            self.hyphenate = hyphenate;
        }
        if let Some(pos) = self.entries.iter().position(|(idx, _)| *idx == chunk_idx) {
            let entry = self.entries.remove(pos);
            let out = entry.1.clone();
            self.entries.push(entry);
            return Some(out);
        }
        let prepared = prepare()?;
        if self.entries.len() >= RENDER_CHUNK_LRU_CAP {
            self.entries.remove(0);
        }
        self.entries.push((chunk_idx, prepared.clone()));
        Some(prepared)
    }
}

fn prepare_markdown_chunk(raw: &str, hyphenate: bool) -> SharedString {
    let normalized = normalize_latex_environments_cow(raw);
    if hyphenate {
        SharedString::from(hyphenate_markdown_prose(normalized.as_ref()))
    } else {
        SharedString::from(normalized.into_owned())
    }
}

/// Bare LaTeX display math environments wrapped into `$$...$$` for RaTeX rendering and kept
/// intact across virtualized chunk boundaries.
const LATEX_DISPLAY_ENVS: [(&str, &str); 6] = [
    ("\\begin{align}", "\\end{align}"),
    ("\\begin{align*}", "\\end{align*}"),
    ("\\begin{equation}", "\\end{equation}"),
    ("\\begin{equation*}", "\\end{equation*}"),
    ("\\begin{gather}", "\\end{gather}"),
    ("\\begin{gather*}", "\\end{gather*}"),
];

/// An unsaved in-memory Markdown buffer preserved across tab switches, pop-out, and docking.
#[derive(Debug, Clone)]
struct MarkdownDraft {
    path: PathBuf,
    source: SharedString,
    saved_source: SharedString,
    disk_version: Option<DiskVersion>,
}

impl MarkdownDraft {
    fn is_dirty(&self) -> bool {
        !shared_str_eq(&self.source, &self.saved_source)
    }
}

/// Controls whether a save verifies [`DiskVersion`] before overwriting disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    /// Refuse to overwrite if another process modified the file on disk since `expected`.
    Checked,
    /// Overwrite unconditionally after the user explicitly confirmed "Keep mine".
    ForceOverwrite,
}

/// Outcome of checking on-disk modifications and writing a Markdown file atomically.
#[derive(Debug)]
enum MarkdownSaveOutcome {
    /// File was written atomically and refreshed to the returned [`DiskVersion`].
    Saved(DiskVersion),
    /// Another process modified the file on disk since it was loaded or last saved.
    Conflict,
    /// Reading metadata or writing the file failed.
    Io(io::Error),
}

/// Process-wide store of unsaved Markdown drafts keyed by normalized path.
fn drafts() -> &'static Mutex<HashMap<String, MarkdownDraft>> {
    static DRAFTS: OnceLock<Mutex<HashMap<String, MarkdownDraft>>> = OnceLock::new();
    DRAFTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Process-wide set of normalized paths whose opened UTF-8 source began with a UTF-8 BOM
/// (`0xEF 0xBB 0xBF`), so saving re-prepends the BOM instead of silently stripping it.
fn utf8_bom_paths() -> &'static Mutex<HashSet<String>> {
    static UTF8_BOM_PATHS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    UTF8_BOM_PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Records whether `path` had a leading UTF-8 BOM when loaded.
fn set_path_utf8_bom(path: &Path, has_bom: bool) {
    let key = draft_key(path);
    if let Ok(mut set) = utf8_bom_paths().lock() {
        if has_bom {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }
}

/// Returns whether `path` should re-prepend a UTF-8 BOM when saved.
fn path_has_utf8_bom(path: &Path) -> bool {
    let key = draft_key(path);
    utf8_bom_paths()
        .lock()
        .ok()
        .is_some_and(|set| set.contains(&key))
}

/// Process-wide set of normalized paths locked strictly read-only due to load errors or non-UTF-8
/// encodings. Any path in this set is barred from storing drafts or being written in place.
fn locked_read_only() -> &'static Mutex<HashSet<String>> {
    static LOCKED_READ_ONLY: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LOCKED_READ_ONLY.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Marks `path` strictly read-only and discards any in-memory draft for it.
fn lock_path_read_only(path: &Path) {
    discard_draft(path);
    let key = draft_key(path);
    if let Ok(mut set) = locked_read_only().lock() {
        set.insert(key);
    }
}

/// Clears any process-wide read-only lock for `path` after a clean editable UTF-8 load.
fn unlock_path_read_only(path: &Path) {
    let key = draft_key(path);
    if let Ok(mut set) = locked_read_only().lock() {
        set.remove(&key);
    }
}

/// Returns whether `path` is barred from in-place writes in the process-wide read-only lock set.
fn is_path_locked_read_only(path: &Path) -> bool {
    let key = draft_key(path);
    match locked_read_only().lock() {
        Ok(set) => set.contains(&key),
        // Fail closed: if the lock is ever poisoned, refuse to overwrite disk files.
        Err(_) => true,
    }
}

/// Normalized lookup key for `path` (case-insensitive on Windows, exact elsewhere).
fn draft_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

/// Whether two paths refer to the same draft slot.
fn same_draft_path(a: &Path, b: &Path) -> bool {
    draft_key(a) == draft_key(b)
}

/// O(1) pointer-equality fast path before falling back to full string equality.
fn shared_str_eq(a: &SharedString, b: &SharedString) -> bool {
    let (a, b) = (a.as_str(), b.as_str());
    (std::ptr::eq(a.as_ptr(), b.as_ptr()) && a.len() == b.len()) || a == b
}

/// Stores or removes the unsaved draft for `path` based on whether `source` differs from `saved_source`.
///
/// Paths in the process-wide read-only lock set never accept drafts and have any existing draft discarded.
fn upsert_draft(
    path: &Path,
    source: &SharedString,
    saved_source: &SharedString,
    disk_version: Option<DiskVersion>,
) {
    if is_path_locked_read_only(path) {
        discard_draft(path);
        return;
    }
    let key = draft_key(path);
    let Ok(mut map) = drafts().lock() else {
        return;
    };
    if shared_str_eq(source, saved_source) {
        map.remove(&key);
    } else {
        let preserved_version = disk_version.or_else(|| {
            map.get(&key)
                .and_then(|existing| existing.disk_version.clone())
        });
        map.insert(
            key,
            MarkdownDraft {
                path: path.to_path_buf(),
                source: source.clone(),
                saved_source: saved_source.clone(),
                disk_version: preserved_version,
            },
        );
    }
}

/// Returns the stored unsaved draft for `path`, if any.
fn get_draft(path: &Path) -> Option<MarkdownDraft> {
    let key = draft_key(path);
    drafts().lock().ok()?.get(&key).cloned()
}

/// Updates the shared draft store after `written` has been persisted to `path`.
fn mark_draft_saved(path: &Path, written: &SharedString, new_version: DiskVersion) {
    let key = draft_key(path);
    let Ok(mut map) = drafts().lock() else {
        return;
    };
    if let Some(entry) = map.get_mut(&key) {
        if shared_str_eq(&entry.source, written) {
            map.remove(&key);
        } else {
            // Newer edits arrived while the background save was in flight.
            entry.saved_source = written.clone();
            entry.disk_version = Some(new_version);
        }
    }
}

/// Verifies `expected` against disk (when `mode` is [`SaveMode::Checked`]) and writes `content`
/// atomically to `path` (re-prepending the UTF-8 BOM when `path` originally had one), returning
/// the refreshed [`DiskVersion`].
fn write_markdown_checked(
    path: &Path,
    content: &str,
    expected: Option<&DiskVersion>,
    mode: SaveMode,
) -> MarkdownSaveOutcome {
    write_markdown_checked_with_bom(path, content, path_has_utf8_bom(path), expected, mode)
}

fn write_markdown_checked_with_bom(
    path: &Path,
    content: &str,
    preserve_bom: bool,
    expected: Option<&DiskVersion>,
    mode: SaveMode,
) -> MarkdownSaveOutcome {
    if mode == SaveMode::Checked
        && let Some(version) = expected
    {
        match version.is_unchanged_on_disk(path) {
            Ok(true) => {}
            Ok(false) => return MarkdownSaveOutcome::Conflict,
            Err(err) => return MarkdownSaveOutcome::Io(err),
        }
    }
    let encoded = encode_markdown_bytes(content, preserve_bom);
    match write_bytes_atomic(path, &encoded) {
        Ok(()) => MarkdownSaveOutcome::Saved(DiskVersion::from_bytes(path, &encoded)),
        Err(err) => MarkdownSaveOutcome::Io(err),
    }
}

/// Writes `content` to a unique sibling `<stem>.conflict.<ext>` copy without overwriting any
/// existing file so neither external disk edits nor unsaved drafts are lost on close/quit.
fn write_conflict_sibling(original: &Path, content: &str) -> io::Result<PathBuf> {
    let encoded = encode_markdown_bytes(content, path_has_utf8_bom(original));
    let parent = original
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = file_stem_or_default(original);
    let ext = original
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("md");
    for attempt in 0..1000u32 {
        let candidate = if attempt == 0 {
            parent.join(format!("{stem}.conflict.{ext}"))
        } else {
            parent.join(format!("{stem}.conflict-{attempt}.{ext}"))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&encoded).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(err);
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many existing conflict copies",
    ))
}

/// Returns whether `path` currently has an unsaved Markdown draft in memory.
#[must_use]
pub(crate) fn has_unsaved_draft(path: &Path) -> bool {
    !is_path_locked_read_only(path) && get_draft(path).is_some_and(|draft| draft.is_dirty())
}

/// Discards any unsaved Markdown draft stored for `path`.
pub(crate) fn discard_draft(path: &Path) {
    let key = draft_key(path);
    if let Ok(mut map) = drafts().lock() {
        map.remove(&key);
    }
}

/// Synchronously saves the unsaved Markdown draft for `path` (if any) atomically to disk.
///
/// Refuses to overwrite paths locked read-only or modified externally on disk (writing a sibling
/// `.conflict.md` copy on external modification so neither version is lost).
///
/// Returns `true` when the path is clean or was saved to `path` successfully, and `false` on
/// read-only lock, external conflict, or I/O error.
pub(crate) fn save_draft_sync(path: &Path) -> bool {
    if is_path_locked_read_only(path) {
        discard_draft(path);
        return false;
    }
    let Some(draft) = get_draft(path) else {
        return true;
    };
    if !draft.is_dirty() {
        discard_draft(path);
        return true;
    }
    match write_markdown_checked(
        &draft.path,
        &draft.source,
        draft.disk_version.as_ref(),
        SaveMode::Checked,
    ) {
        MarkdownSaveOutcome::Saved(new_version) => {
            mark_draft_saved(&draft.path, &draft.source, new_version);
            true
        }
        MarkdownSaveOutcome::Conflict => {
            match write_conflict_sibling(&draft.path, &draft.source) {
                Ok(conflict_path) => {
                    log::warn!(
                        "markdown: external change detected on {}; preserved unsaved draft at {}",
                        draft.path.display(),
                        conflict_path.display()
                    );
                    discard_draft(&draft.path);
                }
                Err(err) => {
                    log::error!(
                        "markdown: external change detected on {} and failed to write conflict copy: {err}",
                        draft.path.display()
                    );
                }
            }
            false
        }
        MarkdownSaveOutcome::Io(err) => {
            log::error!(
                "markdown: cannot flush draft {}: {err}",
                draft.path.display()
            );
            false
        }
    }
}

/// Synchronously flushes every unsaved Markdown draft in the process to disk (used on app quit).
///
/// Skips locked read-only files and preserves externally modified files by writing a sibling
/// `.conflict.md` copy rather than silently overwriting external changes.
pub(crate) fn save_all_drafts_sync() {
    let paths: Vec<PathBuf> = {
        let Ok(map) = drafts().lock() else {
            return;
        };
        map.values().map(|draft| draft.path.clone()).collect()
    };
    for path in paths {
        let _ = save_draft_sync(&path);
    }
}

/// Synchronously saves all unsaved Markdown drafts belonging to tabs currently open in `tabs`.
pub(crate) fn flush_pane_markdown_drafts(tabs: TabState) {
    let paths: Vec<PathBuf> = untracked(|| tabs.open_places())
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| is_markdown_path(path))
        .collect();
    for path in paths {
        if save_draft_sync(&path) {
            tabs.set_dirty_resolved(&path, false);
        }
    }
}

/// Runs `close_fn` on `tabs` and synchronously saves any unsaved Markdown drafts whose tabs were
/// closed by `close_fn`.
pub(crate) fn flush_markdown_on_close(tabs: TabState, close_fn: impl FnOnce()) {
    let before: Vec<PathBuf> = untracked(|| tabs.open_places())
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| is_markdown_path(path))
        .collect();
    close_fn();
    for path in before {
        if !tabs.has_file(&path) {
            let _ = save_draft_sync(&path);
        }
    }
}

/// Ensures tab dirty indicators in `tabs` reflect any in-memory unsaved Markdown drafts (e.g.
/// after popping out or docking tabs between windows).
pub(crate) fn sync_dirty_flags(tabs: TabState) {
    let paths: Vec<PathBuf> = untracked(|| tabs.open_places())
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| is_markdown_path(path))
        .collect();
    for path in paths {
        if has_unsaved_draft(&path) {
            tabs.set_dirty_resolved(&path, true);
        }
    }
}

/// Display / editing mode for a Markdown tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MarkdownMode {
    /// Virtualized native reader (default).
    #[default]
    Read,
    /// Side-by-side rope source editor and live virtualized preview.
    Split,
    /// Full-width rope source editor.
    Edit,
}

/// Page layout for the native Markdown reader, mirroring PDF `Ctrl+6` / `Ctrl+7` / `Ctrl+8` / `Ctrl+9`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MarkdownLayout {
    /// Single centered column (`Ctrl+6`).
    #[default]
    Single,
    /// Two side-by-side facing pages (`Ctrl+7`).
    Facing,
    /// Cover page alone, then two-page facing spreads (`Ctrl+8`).
    Book,
    /// Three-column multi-page grid overview (`Ctrl+9`).
    Grid,
}

/// Target chunk size used when a short Markdown document switches into multi-page (`Facing`,
/// `Book`, or `Grid`) layout so even 2-6 KB files split cleanly across side-by-side columns.
const MULTI_COLUMN_CHUNK_BYTES: usize = 1800;
/// Vertical scroll step for `ArrowUp` / `ArrowDown` / `j` / `k` in Markdown Read mode (points).
const MD_LINE_SCROLL_STEP: f32 = 72.0;
/// Horizontal scroll step for `ArrowLeft` / `ArrowRight` / `h` / `l` in Markdown Read mode (points).
const MD_HORIZONTAL_SCROLL_STEP: f32 = 120.0;
/// Share of the viewport height scrolled by `PageUp` / `PageDown` / `Space` in Markdown Read mode.
const MD_SCREEN_SCROLL_FRACTION: f32 = 0.88;
/// Minimum screen-scroll distance when viewport metrics have not arrived yet (points).
const MD_MIN_SCREEN_SCROLL: f32 = 240.0;
/// Live scroll metrics for one axis `(offset, content_size, viewport_size)` in logical points.
#[derive(Debug, Clone, Copy, Default)]
struct ScrollMetrics {
    offset: f32,
    content: f32,
    viewport: f32,
}

impl ScrollMetrics {
    /// Maximum reachable scroll offset along this axis.
    fn max_offset(self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    /// Computes the next clamped scroll offset after stepping by `delta` points.
    fn stepped(self, delta: f32) -> f32 {
        let max = self.max_offset();
        if max > 0.0 {
            (self.offset + delta).clamp(0.0, max)
        } else {
            (self.offset + delta).max(0.0)
        }
    }
}

/// Computes the minimum horizontal content width (points) for the Markdown reader so that
/// multi-column layouts, enlarged zoomed pages, or wide custom CSS pages expand past narrow
/// windows and become horizontally scrollable without adding horizontal scrollbars at normal size.
pub(crate) fn markdown_min_content_width(
    layout: MarkdownLayout,
    font_pt: f32,
    css_max_width_px: Option<f32>,
) -> f32 {
    let font_scale = (font_pt / 14.0).clamp(1.0, 3.0);
    let base = match layout {
        MarkdownLayout::Single => {
            if font_pt > 15.0 {
                (680.0 * font_scale).round()
            } else {
                0.0
            }
        }
        MarkdownLayout::Facing | MarkdownLayout::Book => (960.0 * font_scale).round(),
        MarkdownLayout::Grid => (1180.0 * font_scale).round(),
    };
    let css_floor = css_max_width_px
        .filter(|w| w.is_finite() && *w > 900.0)
        .unwrap_or(0.0);
    base.max(css_floor)
}

/// Reactive state of the native Markdown reader and editor inside one [`crate::panes::Pane`].
#[derive(Clone, Copy)]
pub(crate) struct MarkdownState {
    owner: Owner,
    tabs: TabState,
    editor_ref: ComponentRef<Editor>,
    focus_ref: ElementRef,
    list_ref: ElementRef,
    hscroll_ref: ElementRef,
    v_scroll: Stored<ScrollMetrics>,
    h_scroll: Stored<ScrollMetrics>,
    path: Signal<Option<PathBuf>>,
    backing: Signal<MarkdownBacking>,
    source: Signal<SharedString>,
    saved_source: Signal<SharedString>,
    chunk_ranges: Signal<Arc<Vec<Range<u64>>>>,
    doc_gen: Signal<u64>,
    stats: Signal<(usize, usize)>,
    mode: Signal<MarkdownMode>,
    layout: Signal<MarkdownLayout>,
    continuous: Signal<bool>,
    full_width: Signal<bool>,
    width_popover_open: Signal<bool>,
    editor_rev: Signal<u64>,
    loading: Signal<bool>,
    read_only: Signal<bool>,
    read_only_notice: Signal<Option<String>>,
    exporting: Signal<bool>,
    notice: Signal<Option<String>>,
    load_error: Signal<Option<String>>,
    disk_version: Stored<Option<DiskVersion>>,
    load_gen: Stored<u64>,
    load_cancel: Stored<Option<Arc<AtomicBool>>>,
    load_task: Stored<Option<Spawned<()>>>,
    chunks_dirty: Stored<bool>,
    debounce_timer: Stored<Option<Spawned<()>>>,
    notice_timer: Stored<Option<Spawned<()>>>,
}

impl MarkdownState {
    /// Creates an empty Markdown state synchronized with `tabs`.
    pub(crate) fn new(tabs: TabState) -> Self {
        let state = Self {
            owner: Owner::current(),
            tabs,
            editor_ref: component_ref::<Editor>(),
            focus_ref: element_ref(),
            list_ref: element_ref(),
            hscroll_ref: element_ref(),
            v_scroll: stored(ScrollMetrics::default()),
            h_scroll: stored(ScrollMetrics::default()),
            path: signal(None),
            backing: signal(MarkdownBacking::Empty),
            source: signal(SharedString::default()),
            saved_source: signal(SharedString::default()),
            chunk_ranges: signal(Arc::new(Vec::new())),
            doc_gen: signal(0),
            stats: signal((0, 0)),
            mode: signal(MarkdownMode::Read),
            layout: signal(MarkdownLayout::Single),
            continuous: signal(true),
            full_width: signal(false),
            width_popover_open: signal(false),
            editor_rev: signal(0),
            loading: signal(false),
            read_only: signal(false),
            read_only_notice: signal(None),
            exporting: signal(false),
            notice: signal(None),
            load_error: signal(None),
            disk_version: stored(None),
            load_gen: stored(0),
            load_cancel: stored(None),
            load_task: stored(None),
            chunks_dirty: stored(false),
            debounce_timer: stored(None),
            notice_timer: stored(None),
        };
        // Memoize the active Markdown path so unrelated tab-strip mutations (dirty dot, order,
        // other tabs) never re-run the loader effect.
        let target_md = computed(move || tabs.shown_path().filter(|p| is_markdown_path(p)));
        effect(move || {
            let target = target_md.get();
            if untracked(|| state.path.get()) != target {
                state.load_path(target, false, false);
            }
        });
        // Reflect unsaved Markdown edits on the active tab's dirty indicator.
        effect(move || {
            let dirty = state.is_dirty();
            if let Some(path) = state.path.get() {
                tabs.set_dirty_resolved(&path, dirty);
            }
        });
        on_app_quit(move || {
            save_all_drafts_sync();
            async {}
        });
        state
    }

    /// Whether interactive edits and in-place saves are locked for the active Markdown buffer.
    #[must_use]
    pub(crate) fn is_edit_locked(self) -> bool {
        self.load_error.with(Option::is_some)
            || self.loading.get()
            || self.read_only.get()
            || self.backing.with(MarkdownBacking::is_disk_backed)
    }

    /// Returns a zero-copy clone of the active Markdown buffer (including unsaved edits), reading
    /// from disk on demand when the document is opened in large-file disk-backed Read mode.
    pub(crate) fn current_source(self) -> SharedString {
        if let Some(disk) = untracked(|| self.backing.with(MarkdownBacking::disk_backing)) {
            return match read_markdown_text_for_export(&disk.path) {
                Ok(text) => SharedString::from(text),
                Err(err) => {
                    log::warn!("markdown: cannot read {}: {err}", disk.path.display());
                    SharedString::default()
                }
            };
        }
        untracked(|| self.source.get())
    }

    /// Whether the active Markdown buffer has unsaved edits compared to disk.
    #[must_use]
    pub(crate) fn is_dirty(self) -> bool {
        if self.path.with(Option::is_none) || self.is_edit_locked() {
            return false;
        }
        self.source
            .with(|cur| self.saved_source.with(|saved| !shared_str_eq(cur, saved)))
    }

    /// Current display/editing mode (`Read`, `Split`, or `Edit`).
    pub(crate) fn mode(self) -> MarkdownMode {
        self.mode.get()
    }

    /// Current page layout mode (`Single`, `Facing`, `Book`, or `Grid`).
    pub(crate) fn layout(self) -> MarkdownLayout {
        self.layout.get()
    }

    /// Whether the reader uses continuous flow (`true`) or framed discrete page cards (`false`).
    pub(crate) fn is_continuous(self) -> bool {
        self.continuous.get()
    }

    /// Focusable reader surface handle used to take keyboard focus and clear sidebar focus flags.
    pub(crate) fn focus_ref(self) -> ElementRef {
        self.focus_ref
    }

    /// Toggles the floating Markdown display-width (`%`) popover.
    pub(crate) fn toggle_width_popover(self) {
        self.width_popover_open.update(|open| *open = !*open);
    }

    /// Closes the floating Markdown display-width (`%`) popover.
    pub(crate) fn close_width_popover(self) {
        self.width_popover_open.set(false);
    }

    /// Whether the Markdown display-width (`%`) popover is currently open.
    #[must_use]
    pub(crate) fn is_width_popover_open(self) -> bool {
        self.width_popover_open.get()
    }

    /// Returns the currently selected Markdown editor text when non-empty.
    pub(crate) fn selected_text(self) -> Option<String> {
        let api = untracked(|| self.editor_ref.api::<EditorApi>())?;
        let text = api.selected_text();
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Scrolls the Markdown reader vertically by `delta` points, clamping to content bounds.
    fn scroll_vertical_by(self, delta: f32) {
        let next = self
            .v_scroll
            .try_with(|m| {
                let target = m.stepped(delta);
                m.offset = target;
                target
            })
            .unwrap_or(0.0);
        self.list_ref.scroll_to_offset(px(next), false);
    }

    /// Scrolls the Markdown reader horizontally by `delta` points, clamping to content bounds.
    fn scroll_horizontal_by(self, delta: f32) {
        let next = self
            .h_scroll
            .try_with(|m| {
                let target = m.stepped(delta);
                m.offset = target;
                target
            })
            .unwrap_or(0.0);
        self.hscroll_ref.scroll_to(point(px(next), px(0.0)), false);
    }

    /// Handles PDF-style canvas layout, zoom, and scroll navigation shortcuts when a Markdown
    /// document is active. Returns `true` if handled.
    pub(crate) fn handle_canvas_command(self, name: &str, reading: Reading) -> bool {
        let set_layout = |layout: MarkdownLayout, label_key: &str| {
            self.layout.set(layout);
            if untracked(|| self.mode.get()) == MarkdownMode::Edit {
                self.set_mode(MarkdownMode::Split);
            }
            self.flash_notice(t!(label_key));
        };
        match name {
            "lineDown" => {
                self.scroll_vertical_by(MD_LINE_SCROLL_STEP);
                true
            }
            "lineUp" => {
                self.scroll_vertical_by(-MD_LINE_SCROLL_STEP);
                true
            }
            "screenDown" | "autoScrollPause" => {
                let step = self
                    .v_scroll
                    .try_with(|m| {
                        (m.viewport * MD_SCREEN_SCROLL_FRACTION).max(MD_MIN_SCREEN_SCROLL)
                    })
                    .unwrap_or(MD_MIN_SCREEN_SCROLL);
                self.scroll_vertical_by(step);
                true
            }
            "screenUp" => {
                let step = self
                    .v_scroll
                    .try_with(|m| {
                        (m.viewport * MD_SCREEN_SCROLL_FRACTION).max(MD_MIN_SCREEN_SCROLL)
                    })
                    .unwrap_or(MD_MIN_SCREEN_SCROLL);
                self.scroll_vertical_by(-step);
                true
            }
            "firstPage" => {
                let _ = self.v_scroll.try_with(|m| m.offset = 0.0);
                self.list_ref.scroll_to_offset(px(0.0), false);
                true
            }
            "lastPage" => {
                let _ = self.v_scroll.try_with(|m| m.offset = m.max_offset());
                self.list_ref.scroll_to_end(false);
                true
            }
            "stepLeft" => {
                self.scroll_horizontal_by(-MD_HORIZONTAL_SCROLL_STEP);
                true
            }
            "stepRight" => {
                self.scroll_horizontal_by(MD_HORIZONTAL_SCROLL_STEP);
                true
            }
            "layoutSingle" => {
                set_layout(MarkdownLayout::Single, "command.layout_single");
                true
            }
            "layoutFacing" | "layoutHorizontal" => {
                set_layout(MarkdownLayout::Facing, "command.layout_facing");
                true
            }
            "layoutBook" => {
                set_layout(MarkdownLayout::Book, "command.layout_book");
                true
            }
            "layoutGrid" => {
                set_layout(MarkdownLayout::Grid, "command.layout_grid");
                true
            }
            "toggleContinuous" => {
                let next = !untracked(|| self.continuous.get());
                self.continuous.set(next);
                self.flash_notice(t!("command.toggle_continuous"));
                true
            }
            "zoomIn" => {
                let next = reading.step_markdown_font_size(1.0);
                self.flash_notice(format!("{} pt", next.round() as u32));
                true
            }
            "zoomOut" => {
                let next = reading.step_markdown_font_size(-1.0);
                self.flash_notice(format!("{} pt", next.round() as u32));
                true
            }
            "actualSize" => {
                let pt = reading.reset_markdown_font_size();
                self.full_width.set(false);
                self.flash_notice(format!("{} pt", pt.round() as u32));
                true
            }
            "fitWidth" => {
                self.full_width.set(true);
                self.flash_notice(t!("command.fit_width"));
                true
            }
            "fitPage" | "fitHeight" => {
                self.full_width.set(false);
                self.flash_notice(t!("command.fit_page"));
                true
            }
            "toggleZoom" => {
                let next = !untracked(|| self.full_width.get());
                self.full_width.set(next);
                self.flash_notice(if next {
                    t!("command.fit_width")
                } else {
                    t!("command.fit_page")
                });
                true
            }
            _ => false,
        }
    }

    /// Current `(lines, words)` counts for the active Markdown buffer.
    pub(crate) fn stats(self) -> (usize, usize) {
        self.stats.get()
    }

    /// Transient status notice shown for the active Markdown buffer (if any).
    pub(crate) fn notice(self) -> Option<String> {
        self.notice.get()
    }

    /// Whether a background PDF export of the active Markdown buffer is in progress.
    pub(crate) fn is_exporting(self) -> bool {
        self.exporting.get()
    }

    /// Switches between `Read`, `Split`, and `Edit`.
    pub(crate) fn set_mode(self, mode: MarkdownMode) {
        if mode != MarkdownMode::Read
            && let Some(disk) = untracked(|| self.backing.with(MarkdownBacking::disk_backing))
        {
            if disk.file_len > MAX_IN_MEMORY_EDIT_BYTES || untracked(|| self.read_only.get()) {
                self.mode.set(MarkdownMode::Read);
                let msg = untracked(|| self.read_only_notice.get())
                    .unwrap_or_else(|| t!("markdown.status.too_large_to_edit"));
                self.flash_notice(msg);
                return;
            }
            self.mode.set(mode);
            let load_seq = self.load_gen.with(|g| {
                *g = g.wrapping_add(1);
                *g
            });
            if let Some(prev) = self.load_task.replace(None) {
                prev.cancel();
            }
            let path = disk.path.clone();
            let path_bg = path.clone();
            self.loading.set(true);
            let task = self.owner.run(|| {
                spawn(async move {
                    enum EditLoad {
                        Utf8 {
                            shared: SharedString,
                            ranges: Vec<Range<u64>>,
                            disk_version: DiskVersion,
                            has_bom: bool,
                        },
                        Legacy {
                            shared: SharedString,
                            ranges: Vec<Range<u64>>,
                            encoding: LegacyEncoding,
                            disk_version: DiskVersion,
                        },
                        Binary(BinaryReason),
                    }

                    let loaded = blocking(move || -> io::Result<EditLoad> {
                        let raw_bytes = fs::read(&path_bg)?;
                        let disk_version = DiskVersion::from_bytes(&path_bg, &raw_bytes);
                        match decode_markdown_bytes(&raw_bytes) {
                            DecodedMarkdown::Utf8 {
                                text: content,
                                has_bom,
                            } => {
                                let ranges = split_markdown_ranges(&content, VIRTUAL_CHUNK_BYTES);
                                Ok(EditLoad::Utf8 {
                                    shared: SharedString::from(content),
                                    ranges,
                                    disk_version,
                                    has_bom,
                                })
                            }
                            DecodedMarkdown::ReadOnlyLegacy { text, encoding } => {
                                let ranges = split_markdown_ranges(&text, VIRTUAL_CHUNK_BYTES);
                                Ok(EditLoad::Legacy {
                                    shared: SharedString::from(text),
                                    ranges,
                                    encoding,
                                    disk_version,
                                })
                            }
                            DecodedMarkdown::BinaryOrUnreadable(reason) => {
                                Ok(EditLoad::Binary(reason))
                            }
                        }
                    })
                    .await;
                    if self.load_gen.with(|cur| *cur) != load_seq {
                        return;
                    }
                    self.load_task.replace(None);
                    match loaded {
                        Ok(Ok(EditLoad::Utf8 {
                            shared,
                            ranges,
                            disk_version,
                            has_bom,
                        })) => {
                            unlock_path_read_only(&path);
                            set_path_utf8_bom(&path, has_bom);
                            let _ = self.disk_version.try_with(|v| *v = Some(disk_version));
                            batch(|| {
                                self.loading.set(false);
                                self.read_only.set(false);
                                self.read_only_notice.set(None);
                                self.load_error.set(None);
                                self.backing.set(MarkdownBacking::InMemory(shared.clone()));
                                self.source.set(shared.clone());
                                self.saved_source.set(shared);
                                self.chunk_ranges.set(Arc::new(ranges));
                                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                                self.chunks_dirty.replace(false);
                                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                            });
                        }
                        Ok(Ok(EditLoad::Legacy {
                            shared,
                            ranges,
                            encoding,
                            disk_version,
                        })) => {
                            lock_path_read_only(&path);
                            let _ = self.disk_version.try_with(|v| *v = Some(disk_version));
                            let ro_notice = t!(encoding.notice_key());
                            batch(|| {
                                self.loading.set(false);
                                self.read_only.set(true);
                                self.read_only_notice.set(Some(ro_notice));
                                self.load_error.set(None);
                                self.backing.set(MarkdownBacking::InMemory(shared.clone()));
                                self.source.set(shared.clone());
                                self.saved_source.set(shared);
                                self.chunk_ranges.set(Arc::new(ranges));
                                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                                self.chunks_dirty.replace(false);
                                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                            });
                            self.tabs.set_dirty_resolved(&path, false);
                        }
                        Ok(Ok(EditLoad::Binary(reason))) => {
                            lock_path_read_only(&path);
                            let _ = self.disk_version.try_with(|v| *v = None);
                            let err_msg = t!(reason.error_key());
                            batch(|| {
                                self.loading.set(false);
                                self.read_only.set(true);
                                self.read_only_notice.set(None);
                                self.load_error.set(Some(err_msg));
                                self.mode.set(MarkdownMode::Read);
                                self.backing.set(MarkdownBacking::Empty);
                                self.source.set(SharedString::default());
                                self.saved_source.set(SharedString::default());
                                self.chunk_ranges.set(Arc::new(Vec::new()));
                                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                                self.stats.set((0, 0));
                                self.chunks_dirty.replace(false);
                                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                            });
                            self.tabs.set_dirty_resolved(&path, false);
                        }
                        Ok(Err(err)) => {
                            log::warn!("markdown: cannot load {} for edit: {err}", path.display());
                            lock_path_read_only(&path);
                            let _ = self.disk_version.try_with(|v| *v = None);
                            batch(|| {
                                self.loading.set(false);
                                self.read_only.set(true);
                                self.load_error.set(Some(err.to_string()));
                                self.mode.set(MarkdownMode::Read);
                            });
                        }
                        Err(err) => {
                            log::warn!("markdown: edit load task failed: {err}");
                            lock_path_read_only(&path);
                            let _ = self.disk_version.try_with(|v| *v = None);
                            batch(|| {
                                self.loading.set(false);
                                self.read_only.set(true);
                                self.load_error.set(Some(err.to_string()));
                                self.mode.set(MarkdownMode::Read);
                            });
                        }
                    }
                })
            });
            self.load_task.replace(Some(task));
            return;
        }
        self.mode.set(mode);
        if mode != MarkdownMode::Edit && self.chunks_dirty.replace(false) {
            // Re-chunk only when edits occurred while the reader preview was hidden.
            let text = untracked(|| self.source.get());
            batch(|| {
                self.chunk_ranges
                    .set(Arc::new(split_markdown_ranges(&text, VIRTUAL_CHUNK_BYTES)));
                self.doc_gen.update(|g| *g = g.wrapping_add(1));
            });
        }
    }

    /// Dispatches a Markdown toolbar or command-palette action against the active Markdown pane.
    pub(crate) fn run_command(self, cmd: MarkdownCommand, reading: Reading) {
        use MarkdownCommand as M;
        match cmd {
            M::ModeRead => self.set_mode(MarkdownMode::Read),
            M::ModeSplit => self.set_mode(MarkdownMode::Split),
            M::ModeEdit => self.set_mode(MarkdownMode::Edit),
            M::FontDecrease => {
                let next = reading.step_markdown_font_size(-1.0);
                self.flash_notice(format!("{} pt", next.round() as u32));
            }
            M::FontIncrease => {
                let next = reading.step_markdown_font_size(1.0);
                self.flash_notice(format!("{} pt", next.round() as u32));
            }
            M::DisplayWidth => self.toggle_width_popover(),
            M::Save => {
                let _ = self.save_now();
            }
            M::SaveAs => {
                let _ = self.save_as_copy();
            }
            M::Reload => {
                let _ = self.reload_from_disk();
            }
            M::ExportPdf => self.export_to_pdf(reading),
            M::FormatBold
            | M::FormatItalic
            | M::FormatHeading
            | M::FormatCode
            | M::FormatCodeBlock
            | M::FormatList
            | M::FormatQuote
            | M::FormatMath
            | M::FormatLink
            | M::FormatTable => {
                if untracked(|| self.path.with(Option::is_none))
                    || untracked(|| self.is_edit_locked())
                {
                    if let Some(msg) = untracked(|| self.read_only_notice.get()) {
                        self.flash_notice(msg);
                    }
                    return;
                }
                if untracked(|| self.mode.get()) == MarkdownMode::Read {
                    self.set_mode(MarkdownMode::Split);
                }
                if untracked(|| self.mode.get()) == MarkdownMode::Read
                    || untracked(|| self.is_edit_locked())
                {
                    return;
                }
                self.apply_markdown_format(cmd);
            }
        }
    }

    /// Attempts to apply `cmd` directly through the mounted NSH `EditorApi`, returning `false`
    /// when the editor component has not finished mounting yet.
    fn try_apply_editor_format(self, cmd: MarkdownCommand) -> bool {
        if untracked(|| self.is_edit_locked()) {
            return true;
        }
        let Some(api) = untracked(|| self.editor_ref.api::<EditorApi>()) else {
            return false;
        };
        let selected = api.selected_text();
        let Some(snippet) = format_markdown_snippet(cmd, &selected) else {
            return true;
        };
        api.insert(snippet);
        api.focus();
        true
    }

    /// Inserts or wraps Markdown formatting at the editor selection, retrying across frames if
    /// the editor was just mounted from `Read -> Split`.
    fn apply_markdown_format(self, cmd: MarkdownCommand) {
        if untracked(|| self.is_edit_locked()) || self.try_apply_editor_format(cmd) {
            return;
        }
        self.owner.run(|| {
            spawn(async move {
                next_frame().await;
                if untracked(|| self.path.with(Option::is_none))
                    || untracked(|| self.is_edit_locked())
                {
                    return;
                }
                if self.try_apply_editor_format(cmd) {
                    return;
                }
                next_frame().await;
                if untracked(|| self.path.with(Option::is_none))
                    || untracked(|| self.is_edit_locked())
                {
                    return;
                }
                if self.try_apply_editor_format(cmd) {
                    return;
                }
                let Some(snippet) = format_markdown_snippet(cmd, "") else {
                    return;
                };
                let current = untracked(|| self.source.get());
                let mut next = String::with_capacity(current.len() + snippet.len());
                next.push_str(&current);
                next.push_str(&snippet);
                self.apply_edit(SharedString::from(next));
                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
            });
        });
    }

    /// Loads `path` (or clears state when `None`).
    ///
    /// When `ignore_draft` is `false`, any unsaved in-memory draft for `path` is restored
    /// immediately without touching disk. Otherwise, disk reading, encoding verification, and
    /// chunking run on a background thread guarded by a monotonic generation counter so rapid tab
    /// switches drop stale results.
    fn load_path(self, path: Option<PathBuf>, ignore_draft: bool, flash_reloaded: bool) {
        let load_seq = self.load_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        if let Some(prev_cancel) = self.load_cancel.replace(None) {
            prev_cancel.store(true, Ordering::Release);
        }
        if let Some(prev) = self.load_task.replace(None) {
            prev.cancel();
        }
        self.cancel_debounce_timer();
        self.notice.set(None);
        self.load_error.set(None);
        self.read_only.set(false);
        self.read_only_notice.set(None);

        let Some(path) = path else {
            let _ = self.disk_version.try_with(|v| *v = None);
            batch(|| {
                self.loading.set(false);
                self.width_popover_open.set(false);
                self.path.set(None);
                self.backing.set(MarkdownBacking::Empty);
                self.source.set(SharedString::default());
                self.saved_source.set(SharedString::default());
                self.chunk_ranges.set(Arc::new(Vec::new()));
                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                self.stats.set((0, 0));
                self.read_only.set(false);
                self.read_only_notice.set(None);
                self.chunks_dirty.replace(false);
                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
            });
            return;
        };

        if !ignore_draft
            && !is_path_locked_read_only(&path)
            && let Some(draft) = get_draft(&path)
        {
            let ranges = Arc::new(split_markdown_ranges(&draft.source, VIRTUAL_CHUNK_BYTES));
            let stats = compute_stats(&draft.source);
            let dirty = draft.is_dirty();
            let _ = self.disk_version.try_with(|v| *v = draft.disk_version);
            batch(|| {
                self.loading.set(false);
                self.path.set(Some(path.clone()));
                self.backing
                    .set(MarkdownBacking::InMemory(draft.source.clone()));
                self.source.set(draft.source);
                self.saved_source.set(draft.saved_source);
                self.chunk_ranges.set(ranges);
                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                self.stats.set(stats);
                self.read_only.set(false);
                self.read_only_notice.set(None);
                self.chunks_dirty.replace(false);
                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
            });
            self.tabs.set_dirty_resolved(&path, dirty);
            return;
        }

        // Clear stale content from the previous document while the new file loads off-thread.
        let switching_file = untracked(|| self.path.get())
            .as_deref()
            .is_none_or(|prev| !same_draft_path(prev, &path));
        let _ = self.disk_version.try_with(|v| *v = None);
        batch(|| {
            self.loading.set(true);
            self.path.set(Some(path.clone()));
            if switching_file {
                self.backing.set(MarkdownBacking::Empty);
                self.source.set(SharedString::default());
                self.saved_source.set(SharedString::default());
                self.chunk_ranges.set(Arc::new(Vec::new()));
                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                self.stats.set((0, 0));
                self.chunks_dirty.replace(false);
                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
            }
        });

        let path_bg = path.clone();
        let cur_mode = untracked(|| self.mode.get());
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.load_cancel.replace(Some(Arc::clone(&cancel_flag)));
        // Spawn under the pane's long-lived `self.owner` rather than the caller's transient effect
        // scope so re-running the effect or mutating tabs cannot cancel an in-flight disk load.
        let task = self.owner.run(|| {
            spawn(async move {
                enum StageOneDoc {
                    InMemoryUtf8 {
                        shared: SharedString,
                        ranges: Vec<Range<u64>>,
                        stats: (usize, usize),
                        disk_version: DiskVersion,
                        has_bom: bool,
                    },
                    InMemoryLegacy {
                        shared: SharedString,
                        ranges: Vec<Range<u64>>,
                        stats: (usize, usize),
                        encoding: LegacyEncoding,
                        disk_version: DiskVersion,
                    },
                    BinaryOrUnreadable {
                        reason: BinaryReason,
                    },
                    DiskComplete {
                        disk: Arc<DiskBackedMarkdown>,
                        ranges: Vec<Range<u64>>,
                        stats: (usize, usize),
                        force_read_only: bool,
                        legacy: Option<LegacyEncoding>,
                    },
                    DiskPrefix {
                        disk: Arc<DiskBackedMarkdown>,
                        prefix_ranges: Vec<Range<u64>>,
                        prefix_stats: (usize, usize),
                        force_read_only: bool,
                        legacy: Option<LegacyEncoding>,
                    },
                }

                let path_stage1 = path_bg.clone();
                let cancel_stage1 = Arc::clone(&cancel_flag);
                let loaded = blocking(move || -> io::Result<StageOneDoc> {
                    let file_len = fs::metadata(&path_stage1)?.len();
                    let consider_disk = file_len > MAX_IN_MEMORY_EDIT_BYTES
                        || (file_len > DISK_BACKED_THRESHOLD_BYTES
                            && cur_mode == MarkdownMode::Read);
                    if consider_disk {
                        let disk_mode = match probe_markdown_file(&path_stage1, file_len)? {
                            ProbeEncoding::Binary(reason) => {
                                return Ok(StageOneDoc::BinaryOrUnreadable { reason });
                            }
                            ProbeEncoding::Legacy(_) if file_len <= MAX_IN_MEMORY_EDIT_BYTES => {
                                // Decode 2..16 MB legacy-encoded files in memory strictly read-only.
                                None
                            }
                            ProbeEncoding::Legacy(
                                LegacyEncoding::Utf16Le | LegacyEncoding::Utf16Be,
                            ) => {
                                return Ok(StageOneDoc::BinaryOrUnreadable {
                                    reason: BinaryReason::Utf16TooLarge,
                                });
                            }
                            ProbeEncoding::Legacy(LegacyEncoding::Windows1252) => Some((
                                DiskEncoding::Windows1252,
                                Some(LegacyEncoding::Windows1252),
                                true,
                            )),
                            ProbeEncoding::Utf8 => Some((
                                DiskEncoding::Utf8,
                                None,
                                file_len > MAX_IN_MEMORY_EDIT_BYTES,
                            )),
                        };
                        if let Some((disk_enc, legacy, force_read_only)) = disk_mode {
                            if file_len > STREAMING_PREFIX_BYTES * 2 {
                                // Stage 1: scan only the leading 256 KB (< 5 ms even on a 1 GB file)
                                // so Page 1 mounts immediately while Stage 2 indexes the full file.
                                let prefix = scan_markdown_file_streaming_bounded(
                                    &path_stage1,
                                    VIRTUAL_CHUNK_BYTES,
                                    Some(STREAMING_PREFIX_BYTES),
                                    Some(&cancel_stage1),
                                )?;
                                let disk = Arc::new(DiskBackedMarkdown::with_encoding(
                                    path_stage1,
                                    file_len,
                                    disk_enc,
                                ));
                                return Ok(StageOneDoc::DiskPrefix {
                                    disk,
                                    prefix_ranges: prefix.ranges,
                                    prefix_stats: prefix.stats,
                                    force_read_only,
                                    legacy,
                                });
                            }
                            let scanned = scan_markdown_file_streaming_bounded(
                                &path_stage1,
                                VIRTUAL_CHUNK_BYTES,
                                None,
                                Some(&cancel_stage1),
                            )?;
                            let disk = Arc::new(DiskBackedMarkdown::with_encoding(
                                path_stage1,
                                scanned.file_len,
                                disk_enc,
                            ));
                            return Ok(StageOneDoc::DiskComplete {
                                disk,
                                ranges: scanned.ranges,
                                stats: scanned.stats,
                                force_read_only,
                                legacy,
                            });
                        }
                    }
                    let raw_bytes = fs::read(&path_stage1)?;
                    let disk_version = DiskVersion::from_bytes(&path_stage1, &raw_bytes);
                    match decode_markdown_bytes(&raw_bytes) {
                        DecodedMarkdown::Utf8 {
                            text: content,
                            has_bom,
                        } => {
                            let ranges = split_markdown_ranges(&content, VIRTUAL_CHUNK_BYTES);
                            let stats = compute_stats(&content);
                            Ok(StageOneDoc::InMemoryUtf8 {
                                shared: SharedString::from(content),
                                ranges,
                                stats,
                                disk_version,
                                has_bom,
                            })
                        }
                        DecodedMarkdown::ReadOnlyLegacy { text, encoding } => {
                            let ranges = split_markdown_ranges(&text, VIRTUAL_CHUNK_BYTES);
                            let stats = compute_stats(&text);
                            Ok(StageOneDoc::InMemoryLegacy {
                                shared: SharedString::from(text),
                                ranges,
                                stats,
                                encoding,
                                disk_version,
                            })
                        }
                        DecodedMarkdown::BinaryOrUnreadable(reason) => {
                            Ok(StageOneDoc::BinaryOrUnreadable { reason })
                        }
                    }
                })
                .await;
                if self.load_gen.with(|cur| *cur) != load_seq {
                    return;
                }
                match loaded {
                    Ok(Ok(StageOneDoc::InMemoryUtf8 {
                        shared,
                        ranges,
                        stats,
                        disk_version,
                        has_bom,
                    })) => {
                        self.load_task.replace(None);
                        unlock_path_read_only(&path);
                        set_path_utf8_bom(&path, has_bom);
                        let _ = self.disk_version.try_with(|v| *v = Some(disk_version));
                        batch(|| {
                            self.loading.set(false);
                            self.read_only.set(false);
                            self.read_only_notice.set(None);
                            self.backing.set(MarkdownBacking::InMemory(shared.clone()));
                            self.source.set(shared.clone());
                            self.saved_source.set(shared);
                            self.chunk_ranges.set(Arc::new(ranges));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set(stats);
                            self.load_error.set(None);
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                        if flash_reloaded {
                            self.flash_notice(t!("markdown.status.reloaded"));
                        }
                    }
                    Ok(Ok(StageOneDoc::InMemoryLegacy {
                        shared,
                        ranges,
                        stats,
                        encoding,
                        disk_version,
                    })) => {
                        self.load_task.replace(None);
                        lock_path_read_only(&path);
                        let _ = self.disk_version.try_with(|v| *v = Some(disk_version));
                        let ro_notice = t!(encoding.notice_key());
                        batch(|| {
                            self.loading.set(false);
                            self.read_only.set(true);
                            self.read_only_notice.set(Some(ro_notice));
                            self.backing.set(MarkdownBacking::InMemory(shared.clone()));
                            self.source.set(shared.clone());
                            self.saved_source.set(shared);
                            self.chunk_ranges.set(Arc::new(ranges));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set(stats);
                            self.load_error.set(None);
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                        if flash_reloaded {
                            self.flash_notice(t!("markdown.status.reloaded"));
                        }
                    }
                    Ok(Ok(StageOneDoc::BinaryOrUnreadable { reason })) => {
                        self.load_task.replace(None);
                        lock_path_read_only(&path);
                        let _ = self.disk_version.try_with(|v| *v = None);
                        let err_msg = t!(reason.error_key());
                        batch(|| {
                            self.loading.set(false);
                            self.read_only.set(true);
                            self.read_only_notice.set(None);
                            self.backing.set(MarkdownBacking::Empty);
                            self.source.set(SharedString::default());
                            self.saved_source.set(SharedString::default());
                            self.chunk_ranges.set(Arc::new(Vec::new()));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set((0, 0));
                            self.load_error.set(Some(err_msg));
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                    }
                    Ok(Ok(StageOneDoc::DiskComplete {
                        disk,
                        ranges,
                        stats,
                        force_read_only,
                        legacy,
                    })) => {
                        self.load_task.replace(None);
                        let _ = self.disk_version.try_with(|v| *v = None);
                        let locked = force_read_only || legacy.is_some();
                        if locked {
                            lock_path_read_only(&path);
                        } else {
                            unlock_path_read_only(&path);
                        }
                        let ro_notice = legacy.map(|enc| t!(enc.notice_key())).or_else(|| {
                            force_read_only.then(|| t!("markdown.status.too_large_to_edit"))
                        });
                        batch(|| {
                            self.loading.set(false);
                            if locked {
                                self.mode.set(MarkdownMode::Read);
                            }
                            self.read_only.set(locked);
                            self.read_only_notice.set(ro_notice);
                            self.backing.set(MarkdownBacking::DiskBacked(disk));
                            self.source.set(SharedString::default());
                            self.saved_source.set(SharedString::default());
                            self.chunk_ranges.set(Arc::new(ranges));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set(stats);
                            self.load_error.set(None);
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                        if flash_reloaded {
                            self.flash_notice(t!("markdown.status.reloaded"));
                        }
                    }
                    Ok(Ok(StageOneDoc::DiskPrefix {
                        disk,
                        prefix_ranges,
                        prefix_stats,
                        force_read_only,
                        legacy,
                    })) => {
                        let _ = self.disk_version.try_with(|v| *v = None);
                        let locked = force_read_only || legacy.is_some();
                        if locked {
                            lock_path_read_only(&path);
                        } else {
                            unlock_path_read_only(&path);
                        }
                        let ro_notice = legacy.map(|enc| t!(enc.notice_key())).or_else(|| {
                            force_read_only.then(|| t!("markdown.status.too_large_to_edit"))
                        });
                        batch(|| {
                            self.loading.set(false);
                            if locked {
                                self.mode.set(MarkdownMode::Read);
                            }
                            self.read_only.set(locked);
                            self.read_only_notice.set(ro_notice);
                            self.backing.set(MarkdownBacking::DiskBacked(disk));
                            self.source.set(SharedString::default());
                            self.saved_source.set(SharedString::default());
                            self.chunk_ranges.set(Arc::new(prefix_ranges));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set(prefix_stats);
                            self.load_error.set(None);
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                        if flash_reloaded {
                            self.flash_notice(t!("markdown.status.reloaded"));
                        }
                        // Stage 2: stream-index the full file off-thread without blocking Page 1.
                        let path_stage2 = path_bg;
                        let cancel_stage2 = cancel_flag;
                        let full = blocking(move || {
                            scan_markdown_file_streaming_bounded(
                                &path_stage2,
                                VIRTUAL_CHUNK_BYTES,
                                None,
                                Some(&cancel_stage2),
                            )
                        })
                        .await;
                        if self.load_gen.with(|cur| *cur) != load_seq {
                            return;
                        }
                        self.load_task.replace(None);
                        if let Ok(Ok(scanned)) = full
                            && !scanned.cancelled
                        {
                            batch(|| {
                                self.chunk_ranges.set(Arc::new(scanned.ranges));
                                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                                self.stats.set(scanned.stats);
                            });
                        }
                    }
                    Ok(Err(err)) => {
                        self.load_task.replace(None);
                        lock_path_read_only(&path);
                        let _ = self.disk_version.try_with(|v| *v = None);
                        log::warn!("markdown: cannot read {}: {err}", path.display());
                        batch(|| {
                            self.loading.set(false);
                            self.read_only.set(true);
                            self.read_only_notice.set(None);
                            self.backing.set(MarkdownBacking::Empty);
                            self.source.set(SharedString::default());
                            self.saved_source.set(SharedString::default());
                            self.chunk_ranges.set(Arc::new(Vec::new()));
                            self.doc_gen.update(|g| *g = g.wrapping_add(1));
                            self.stats.set((0, 0));
                            self.load_error.set(Some(err.to_string()));
                            self.chunks_dirty.replace(false);
                            self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                    }
                    Err(err) => {
                        self.load_task.replace(None);
                        lock_path_read_only(&path);
                        let _ = self.disk_version.try_with(|v| *v = None);
                        log::warn!("markdown: load task failed for {}: {err}", path.display());
                        batch(|| {
                            self.loading.set(false);
                            self.read_only.set(true);
                            self.read_only_notice.set(None);
                            self.load_error.set(Some(err.to_string()));
                        });
                        self.tabs.set_dirty_resolved(&path, false);
                    }
                }
            })
        });
        self.load_task.replace(Some(task));
    }

    /// Applies an interactive edit from the rope `Editor`, storing the zero-copy `SharedString`
    /// in both reactive state and the shared draft map, and updating chunks/stats (debounced on
    /// large files with prior timer cancellation).
    fn apply_edit(self, next: SharedString) {
        if untracked(|| self.is_edit_locked()) {
            return;
        }
        let active_path = untracked(|| self.path.get());
        if active_path.as_deref().is_some_and(is_path_locked_read_only) {
            return;
        }
        let len = next.len();
        self.backing.set(MarkdownBacking::InMemory(next.clone()));
        self.source.set(next.clone());
        if let Some(path) = active_path {
            let saved = untracked(|| self.saved_source.get());
            let version = self.disk_version.try_with(|v| v.clone()).flatten();
            upsert_draft(&path, &next, &saved, version);
        }
        let mode = untracked(|| self.mode.get());
        if len <= LIVE_PREVIEW_DEBOUNCE_THRESHOLD {
            self.cancel_debounce_timer();
            self.stats.set(compute_stats(&next));
            if mode == MarkdownMode::Edit {
                self.chunks_dirty.replace(true);
            } else {
                batch(|| {
                    self.chunk_ranges
                        .set(Arc::new(split_markdown_ranges(&next, VIRTUAL_CHUNK_BYTES)));
                    self.doc_gen.update(|g| *g = g.wrapping_add(1));
                });
                self.chunks_dirty.replace(false);
            }
            return;
        }
        if mode == MarkdownMode::Edit {
            self.chunks_dirty.replace(true);
        }
        self.cancel_debounce_timer();
        let handle = self.owner.run(|| {
            set_timeout(LIVE_PREVIEW_DEBOUNCE, move || {
                self.debounce_timer.replace(None);
                let latest = untracked(|| self.source.get());
                self.stats.set(compute_stats(&latest));
                if untracked(|| self.mode.get()) != MarkdownMode::Edit {
                    batch(|| {
                        self.chunk_ranges.set(Arc::new(split_markdown_ranges(
                            &latest,
                            VIRTUAL_CHUNK_BYTES,
                        )));
                        self.doc_gen.update(|g| *g = g.wrapping_add(1));
                    });
                    self.chunks_dirty.replace(false);
                } else {
                    self.chunks_dirty.replace(true);
                }
            })
        });
        self.debounce_timer.replace(Some(handle));
    }

    /// Saves the active Markdown buffer back to its file on disk (`Ctrl+S`).
    ///
    /// Returns `true` if this pane handled the save (whether clean or dirty).
    pub(crate) fn save_now(self) -> bool {
        let Some(path) = untracked(|| self.path.get()) else {
            return false;
        };
        self.save_path(path);
        true
    }

    /// Saves the Markdown buffer for `path` (active or stored draft) asynchronously via atomic
    /// write after verifying the file was not externally modified on disk.
    pub(crate) fn save_path(self, path: PathBuf) {
        let is_active = untracked(|| self.path.get())
            .as_deref()
            .is_some_and(|cur| same_draft_path(cur, &path));
        if is_path_locked_read_only(&path) || (is_active && untracked(|| self.is_edit_locked())) {
            if is_path_locked_read_only(&path) {
                discard_draft(&path);
                self.tabs.set_dirty_resolved(&path, false);
            }
            if is_active && let Some(msg) = untracked(|| self.read_only_notice.get()) {
                self.flash_notice(msg);
            }
            return;
        }
        let (content, saved, expected_version) = if is_active {
            let version = self.disk_version.try_with(|v| v.clone()).flatten();
            untracked(|| (self.source.get(), self.saved_source.get(), version))
        } else if let Some(draft) = get_draft(&path) {
            (draft.source, draft.saved_source, draft.disk_version)
        } else {
            self.tabs.set_dirty_resolved(&path, false);
            return;
        };
        if shared_str_eq(&content, &saved) {
            self.tabs.set_dirty_resolved(&path, false);
            if is_active {
                self.flash_notice(t!("markdown.status.saved"));
            }
            return;
        }
        self.run_save(path, content, expected_version, SaveMode::Checked);
    }

    /// Executes an asynchronous atomic write of `content` to `path` under `mode`, refreshing
    /// [`DiskVersion`] on success or presenting a conflict resolution dialog when externally modified.
    fn run_save(
        self,
        path: PathBuf,
        content: SharedString,
        expected_version: Option<DiskVersion>,
        mode: SaveMode,
    ) {
        let path_bg = path.clone();
        let content_bg = content.clone();
        self.owner.run(|| {
            spawn(async move {
                let outcome = blocking(move || {
                    write_markdown_checked(&path_bg, &content_bg, expected_version.as_ref(), mode)
                })
                .await;
                match outcome {
                    Ok(MarkdownSaveOutcome::Saved(fresh_version)) => {
                        mark_draft_saved(&path, &content, fresh_version.clone());
                        let still_active = untracked(|| self.path.get())
                            .as_deref()
                            .is_some_and(|cur| same_draft_path(cur, &path));
                        if still_active {
                            let _ = self.disk_version.try_with(|v| *v = Some(fresh_version));
                            self.saved_source.set(content.clone());
                            let still_dirty =
                                untracked(|| !shared_str_eq(&self.source.get(), &content));
                            self.tabs.set_dirty_resolved(&path, still_dirty);
                            self.flash_notice(t!("markdown.status.saved"));
                        } else {
                            self.tabs
                                .set_dirty_resolved(&path, has_unsaved_draft(&path));
                        }
                    }
                    Ok(MarkdownSaveOutcome::Conflict) => {
                        self.prompt_save_conflict(path, content);
                    }
                    Ok(MarkdownSaveOutcome::Io(err)) => {
                        log::warn!("markdown: cannot save {}: {err}", path.display());
                        self.flash_notice(t!("markdown.status.save_failed", error = err));
                    }
                    Err(err) => {
                        log::warn!("markdown: save task failed for {}: {err}", path.display());
                        self.flash_notice(t!("markdown.status.save_failed", error = err));
                    }
                }
            });
        });
    }

    /// Shows a native alert dialog when `path` was modified externally on disk, offering
    /// Keep mine, Keep theirs, and Save as copy without silently overwriting external changes.
    fn prompt_save_conflict(self, path: PathBuf, fallback_content: SharedString) {
        let name = file_name_or_empty(&path);
        let answer = alert_dialog()
            .title(t!("markdown.conflict.title", name = name))
            .description(t!("markdown.conflict.description"))
            .action("keep_theirs", t!("markdown.conflict.keep_theirs"))
            .destructive("keep_mine", t!("markdown.conflict.keep_mine"))
            .action("save_as_copy", t!("markdown.conflict.save_as_copy"))
            .close_on_backdrop_press(true)
            .close_on_escape(true)
            .show();
        self.owner.run(|| {
            spawn(async move {
                let Ok(reply) = answer.await else {
                    return;
                };
                match reply.action.as_deref() {
                    Some("keep_mine") => {
                        if is_path_locked_read_only(&path) {
                            return;
                        }
                        let still_active = untracked(|| self.path.get())
                            .as_deref()
                            .is_some_and(|cur| same_draft_path(cur, &path));
                        if still_active && untracked(|| self.is_edit_locked()) {
                            return;
                        }
                        let latest = if still_active {
                            untracked(|| self.source.get())
                        } else {
                            get_draft(&path)
                                .map(|draft| draft.source)
                                .unwrap_or(fallback_content)
                        };
                        self.run_save(path, latest, None, SaveMode::ForceOverwrite);
                    }
                    Some("keep_theirs") => {
                        discard_draft(&path);
                        self.tabs.set_dirty_resolved(&path, false);
                        let still_active = untracked(|| self.path.get())
                            .as_deref()
                            .is_some_and(|cur| same_draft_path(cur, &path));
                        if still_active {
                            self.load_path(Some(path), true, true);
                        }
                    }
                    Some("save_as_copy") => {
                        self.save_as_copy_path(path);
                    }
                    _ => {}
                }
            });
        });
    }

    /// Saves a copy of the active Markdown buffer to a new `.md` path (`Ctrl+Shift+S`).
    pub(crate) fn save_as_copy(self) -> bool {
        let Some(original) = untracked(|| self.path.get()) else {
            return false;
        };
        self.save_as_copy_path(original);
        true
    }

    /// Saves a copy of `original` (using live unsaved edits or decoded read-only text) to a
    /// user-chosen `.md` path as UTF-8.
    pub(crate) fn save_as_copy_path(self, original: PathBuf) {
        let is_active = untracked(|| self.path.get())
            .as_deref()
            .is_some_and(|cur| same_draft_path(cur, &original));
        if is_active && untracked(|| self.load_error.with(Option::is_some)) {
            if let Some(err) = untracked(|| self.load_error.get()) {
                self.flash_notice(err);
            }
            return;
        }
        let stem = file_stem_or_default(&original);
        let in_memory =
            if is_active && !untracked(|| self.backing.with(MarkdownBacking::is_disk_backed)) {
                Some(untracked(|| self.source.get()))
            } else {
                get_draft(&original).map(|draft| draft.source)
            };
        let answer = file_dialog()
            .title(t!("markdown.save_as.title"))
            .file_name(format!("{stem}.md"))
            .filter(FileFilter::new("Markdown", ["md", "markdown"]))
            .save_file();
        self.owner.run(|| {
            spawn(async move {
                let Ok(Some(target)) = answer.await else {
                    return;
                };
                let target_bg = target.clone();
                let preserve_bom = path_has_utf8_bom(&original);
                let written = blocking(move || -> std::io::Result<()> {
                    match in_memory {
                        Some(content) => {
                            let encoded = encode_markdown_bytes(&content, preserve_bom);
                            write_bytes_atomic(&target_bg, &encoded)
                        }
                        None => {
                            let raw = fs::read(&original)?;
                            let has_bom = preserve_bom || raw.starts_with(UTF8_BOM);
                            let content = match decode_markdown_bytes(&raw) {
                                DecodedMarkdown::Utf8 { text, .. }
                                | DecodedMarkdown::ReadOnlyLegacy { text, .. } => text,
                                DecodedMarkdown::BinaryOrUnreadable(_) => {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "file is binary or not valid text",
                                    ));
                                }
                            };
                            let encoded = encode_markdown_bytes(&content, has_bom);
                            write_bytes_atomic(&target_bg, &encoded)
                        }
                    }
                })
                .await;
                match flatten_task_result(written) {
                    Ok(()) => {
                        let name = file_name_or_empty(&target);
                        self.flash_notice(t!("markdown.status.saved_as", name = name));
                    }
                    Err(err) => {
                        self.flash_notice(t!("markdown.status.save_failed", error = err));
                    }
                }
            });
        });
    }

    /// Discards unsaved edits for `path`, reverting the active buffer if `path` is currently shown.
    pub(crate) fn discard_path(self, path: PathBuf) {
        discard_draft(&path);
        self.tabs.set_dirty_resolved(&path, false);
        let is_active = untracked(|| self.path.get())
            .as_deref()
            .is_some_and(|cur| same_draft_path(cur, &path));
        if is_active && !untracked(|| self.backing.with(MarkdownBacking::is_disk_backed)) {
            self.cancel_debounce_timer();
            let saved = untracked(|| self.saved_source.get());
            let ranges = Arc::new(split_markdown_ranges(&saved, VIRTUAL_CHUNK_BYTES));
            let stats = compute_stats(&saved);
            batch(|| {
                self.backing.set(MarkdownBacking::InMemory(saved.clone()));
                self.source.set(saved);
                self.chunk_ranges.set(ranges);
                self.doc_gen.update(|g| *g = g.wrapping_add(1));
                self.stats.set(stats);
                self.chunks_dirty.replace(false);
                self.editor_rev.update(|rev| *rev = rev.wrapping_add(1));
            });
        }
    }

    /// Reloads the active Markdown file from disk (`Ctrl+R`), flashing `"Reloaded"` only on success.
    pub(crate) fn reload_from_disk(self) -> bool {
        let Some(path) = untracked(|| self.path.get()) else {
            return false;
        };
        discard_draft(&path);
        self.load_path(Some(path), true, true);
        true
    }

    /// Exports the current Markdown buffer (including any unsaved edits) to a paginated ISO A4
    /// PDF using `ecclesia_core::markdown_pdf` on a background thread.
    pub(crate) fn export_to_pdf(self, reading: Reading) {
        if untracked(|| self.exporting.get()) || untracked(|| self.load_error.with(Option::is_some))
        {
            return;
        }
        let Some(original) = untracked(|| self.path.get()) else {
            return;
        };
        self.exporting.set(true);
        let stem = file_stem_or_default(&original);
        let in_memory_content = (!untracked(|| self.backing.with(MarkdownBacking::is_disk_backed)))
            .then(|| untracked(|| self.source.get()));
        let (font_size, style) = untracked(|| reading.markdown_export_config());
        let answer = file_dialog()
            .title(t!("markdown.export_pdf.title"))
            .file_name(format!("{stem}.pdf"))
            .filter(FileFilter::new(t!("open.filter.pdf"), ["pdf"]))
            .save_file();
        self.owner.run(|| {
            spawn(async move {
                let Ok(Some(target)) = answer.await else {
                    self.exporting.set(false);
                    return;
                };
                self.notice.set(Some(t!("markdown.status.exporting")));
                let target_bg = target.clone();
                let result = blocking(move || -> Result<(), String> {
                    let content = match in_memory_content {
                        Some(shared) => shared,
                        None => SharedString::from(
                            read_markdown_text_for_export(&original)
                                .map_err(|err| err.to_string())?,
                        ),
                    };
                    let pdf = render_markdown_to_a4_pdf_with_style(&content, font_size, &style)
                        .map_err(|err| err.to_string())?;
                    write_bytes_atomic(&target_bg, &pdf).map_err(|err| err.to_string())
                })
                .await;
                self.exporting.set(false);
                match flatten_task_result(result) {
                    Ok(()) => {
                        let name = file_name_or_empty(&target);
                        self.flash_notice(t!("markdown.status.exported", name = name));
                    }
                    Err(err) => {
                        log::warn!("markdown export pdf failed: {err}");
                        self.flash_notice(t!("markdown.status.export_failed", error = err));
                    }
                }
            });
        });
    }

    fn cancel_debounce_timer(self) {
        if let Some(prev) = self.debounce_timer.replace(None) {
            prev.cancel();
        }
    }

    fn flash_notice(self, message: String) {
        if let Some(prev) = self.notice_timer.replace(None) {
            prev.cancel();
        }
        self.notice.set(Some(message));
        let handle = self.owner.run(|| {
            set_timeout(Duration::from_secs(3), move || {
                self.notice_timer.replace(None);
                self.notice.set(None);
            })
        });
        self.notice_timer.replace(Some(handle));
    }
}

/// Builds the Markdown replacement text for a formatting command given the currently selected
/// text (`""` when the caret is collapsed). Returns `None` for non-formatting commands.
fn format_markdown_snippet(cmd: MarkdownCommand, selected: &str) -> Option<String> {
    use MarkdownCommand as M;
    let inline = |prefix: &str, suffix: &str, placeholder: &str| {
        let inner = if selected.is_empty() {
            placeholder
        } else {
            selected
        };
        format!("{prefix}{inner}{suffix}")
    };
    let snippet = match cmd {
        M::FormatBold => inline("**", "**", "bold text"),
        M::FormatItalic => inline("*", "*", "italic text"),
        M::FormatCode => inline("`", "`", "code"),
        M::FormatMath => inline("$$", "$$", "x^2 + y^2"),
        M::FormatLink => inline("[", "](https://)", "link text"),
        M::FormatHeading => {
            if selected.is_empty() {
                "\n## Heading\n".to_owned()
            } else {
                format!("\n## {selected}\n")
            }
        }
        M::FormatCodeBlock => {
            if selected.is_empty() {
                "\n```\ncode\n```\n".to_owned()
            } else {
                format!("\n```\n{selected}\n```\n")
            }
        }
        M::FormatList => {
            if selected.is_empty() {
                "\n- item".to_owned()
            } else {
                selected
                    .lines()
                    .map(|line| format!("- {line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        M::FormatQuote => {
            if selected.is_empty() {
                "\n> quote".to_owned()
            } else {
                selected
                    .lines()
                    .map(|line| format!("> {line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        M::FormatTable => {
            "\n| Column 1 | Column 2 |\n| --- | --- |\n| Value 1 | Value 2 |\n".to_owned()
        }
        M::ModeRead
        | M::ModeSplit
        | M::ModeEdit
        | M::FontDecrease
        | M::FontIncrease
        | M::DisplayWidth
        | M::Save
        | M::SaveAs
        | M::Reload
        | M::ExportPdf => return None,
    };
    Some(snippet)
}

fn file_stem_or_default(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_owned())
}

fn file_name_or_empty(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn flatten_task_result<T, E, J>(outcome: Result<Result<T, E>, J>) -> Result<T, String>
where
    E: std::fmt::Display,
    J: std::fmt::Display,
{
    match outcome {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(err)) => Err(err.to_string()),
        Err(err) => Err(err.to_string()),
    }
}

fn count_words_fast(s: &str) -> usize {
    if !s.is_ascii() {
        return s.split_whitespace().count();
    }
    let mut words = 0usize;
    let mut in_word = false;
    for &b in s.as_bytes() {
        let ws = matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C);
        if !ws && !in_word {
            words += 1;
        }
        in_word = !ws;
    }
    words
}

fn compute_stats(src: &str) -> (usize, usize) {
    let lines = src.lines().count();
    let words = count_words_fast(src);
    (lines, words)
}

/// Detects a CommonMark fenced code block opening (`>= 3` backticks or tildes).
///
/// Per CommonMark §4.5, backtick fence info strings cannot contain `` ` ``, so inline spans such
/// as ```` ```foo``` is inline ```` are never misread as opening a code fence.
fn detect_opening_fence(line: &str) -> Option<(char, usize)> {
    let tstart = line.trim_start();
    let first = tstart.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = tstart.chars().take_while(|&c| c == first).count();
    if count >= 3 && (first == '~' || !tstart[count..].contains('`')) {
        Some((first, count))
    } else {
        None
    }
}

/// Returns whether `trimmed` closes an active fenced code block started with `(fch, flen)`.
fn is_closing_fence_line(trimmed: &str, fch: char, flen: usize) -> bool {
    let leading = trimmed.chars().take_while(|&c| c == fch).count();
    leading >= flen && trimmed[leading..].trim().is_empty()
}

/// Returns whether `trimmed` is a Markdown thematic break (`---`, `***`, or `___`).
fn is_thematic_break(trimmed: &str) -> bool {
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == first {
            count += 1;
        } else if !ch.is_ascii_whitespace() {
            return false;
        }
    }
    count >= 3
}

/// Returns whether `trimmed` is a GFM pipe-table separator row (`| --- | :--- | ---: |`).
fn is_gfm_table_separator(trimmed: &str) -> bool {
    let inner = trimmed.trim_matches('|').trim();
    if inner.is_empty() || !trimmed.contains('|') || !inner.contains('-') {
        return false;
    }
    let mut cols = 0usize;
    for cell in inner.split('|') {
        let c = cell.trim();
        let core = c.trim_start_matches(':').trim_end_matches(':');
        if core.is_empty() || !core.chars().all(|ch| ch == '-') {
            return false;
        }
        cols += 1;
    }
    cols >= 2
}

/// Splits a GFM pipe-table row into trimmed cell strings.
fn split_table_row_cells(trimmed: &str) -> Vec<&str> {
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed);
    inner.split('|').map(str::trim).collect()
}

/// Returns whether `chunk` contains a GFM pipe table (header + separator row).
pub(crate) fn chunk_has_gfm_table(chunk: &str) -> bool {
    if !chunk.contains('|') {
        return false;
    }
    let mut prev_has_pipe = false;
    let mut in_fence: Option<(char, usize)> = None;
    for raw in chunk.lines() {
        let trimmed = raw.trim();
        if let Some((fch, flen)) = in_fence {
            if is_closing_fence_line(trimmed, fch, flen) {
                in_fence = None;
            }
            prev_has_pipe = false;
            continue;
        }
        if let Some(fence) = detect_opening_fence(raw) {
            in_fence = Some(fence);
            prev_has_pipe = false;
            continue;
        }
        if prev_has_pipe && is_gfm_table_separator(trimmed) {
            return true;
        }
        prev_has_pipe = !trimmed.is_empty() && trimmed.contains('|');
    }
    false
}

/// Computes proportional CSS grid tracks for a Markdown table inside `chunk` so wide tables wrap
/// cleanly within the available pane width instead of being clipped by `TextView`'s `30 rem`
/// per-column minimum. For tables with 7+ columns, enforces a `96 px` floor per column so the
/// horizontal scrollbar activates cleanly.
pub(crate) fn markdown_table_grid_tracks(chunk: &str) -> Option<String> {
    if !chunk.contains('|') {
        return None;
    }
    let lines: Vec<&str> = chunk.lines().collect();
    let mut in_fence: Option<(char, usize)> = None;
    let mut sep_idx = None;
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some((fch, flen)) = in_fence {
            if is_closing_fence_line(trimmed, fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = detect_opening_fence(raw) {
            in_fence = Some(fence);
            continue;
        }
        if idx > 0 && is_gfm_table_separator(trimmed) && lines[idx - 1].trim().contains('|') {
            sep_idx = Some(idx);
            break;
        }
    }
    let sep = sep_idx?;
    let col_count = split_table_row_cells(lines[sep].trim()).len();
    if col_count < 2 {
        return None;
    }
    let mut col_max_chars = vec![6usize; col_count];
    let mut measure_row = |line: &str| {
        for (i, cell) in split_table_row_cells(line.trim())
            .into_iter()
            .take(col_count)
            .enumerate()
        {
            let len = cell.chars().count();
            if len > col_max_chars[i] {
                col_max_chars[i] = len;
            }
        }
    };
    measure_row(lines[sep - 1]);
    for raw in lines.iter().skip(sep + 1) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.contains('|') {
            break;
        }
        measure_row(trimmed);
    }
    // Use sqrt-compressed weights so short label columns stay compact while wide description
    // columns share the remaining width proportionally without starving narrow columns.
    let weights: Vec<f32> = col_max_chars
        .iter()
        .map(|&n| (n.clamp(6, 120) as f32).sqrt())
        .collect();
    let min_w = weights
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min)
        .max(1.0);
    let min_track = if col_count <= 6 { "0px" } else { "96px" };
    let tracks = weights
        .into_iter()
        .map(|w| {
            let fr = (w / min_w).clamp(1.0, 3.2);
            format!("minmax({min_track}, {fr:.2}fr)")
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some(tracks)
}

/// Builds per-chunk [`TextViewStyles`] overriding `TableGrid` with proportional fit-to-pane column
/// tracks whenever `chunk` contains a GFM table.
fn markdown_table_styles(chunk: Option<&str>) -> TextViewStyles {
    let mut styles = TextViewStyles::default();
    if let Some(tracks) = chunk.and_then(markdown_table_grid_tracks) {
        let col_count = tracks.matches("minmax(").count();
        let min_width = if col_count <= 6 {
            px(0.0)
        } else {
            px((col_count as f32) * 96.0)
        };
        let grid_style = Style::from(
            StyleRefinement::default()
                .w_full()
                .min_w(min_width)
                .grid_template_columns(SharedString::from(tracks)),
        );
        styles.table_grid = Some(PartStyle(grid_style));
    }
    styles
}

/// Computes wide unwrapped CSS grid tracks and total minimum width (points) for a Markdown table
/// inside `chunk` so long paths, formulas, or tokens stay on single crisp lines inside a horizontal
/// scroll container without mid-word wrapping.
pub(crate) fn markdown_table_unwrapped_tracks(chunk: &str) -> Option<(String, f32)> {
    if !chunk.contains('|') {
        return None;
    }
    let lines: Vec<&str> = chunk.lines().collect();
    let mut in_fence: Option<(char, usize)> = None;
    let mut sep_idx = None;
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some((fch, flen)) = in_fence {
            if is_closing_fence_line(trimmed, fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = detect_opening_fence(raw) {
            in_fence = Some(fence);
            continue;
        }
        if idx > 0 && is_gfm_table_separator(trimmed) && lines[idx - 1].trim().contains('|') {
            sep_idx = Some(idx);
            break;
        }
    }
    let sep = sep_idx?;
    let col_count = split_table_row_cells(lines[sep].trim()).len();
    if col_count < 2 {
        return None;
    }
    let mut col_max_chars = vec![8usize; col_count];
    let mut measure_row = |line: &str| {
        for (i, cell) in split_table_row_cells(line.trim())
            .into_iter()
            .take(col_count)
            .enumerate()
        {
            let len = cell.chars().count();
            if len > col_max_chars[i] {
                col_max_chars[i] = len;
            }
        }
    };
    measure_row(lines[sep - 1]);
    for raw in lines.iter().skip(sep + 1) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.contains('|') {
            break;
        }
        measure_row(trimmed);
    }

    let col_widths: Vec<f32> = col_max_chars
        .into_iter()
        .map(|chars| ((chars as f32) * 8.5 + 28.0).clamp(96.0, 560.0).round())
        .collect();
    let min_col = col_widths
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min)
        .max(1.0);
    let total_width: f32 = col_widths.iter().sum();
    let tracks = col_widths
        .into_iter()
        .map(|w| {
            let fr = (w / min_col).clamp(1.0, 4.0);
            format!("minmax({w:.0}px, {fr:.2}fr)")
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some((tracks, total_width))
}

/// Builds [`TextViewStyles`] for an interactive Markdown table card in wrapped fit-to-pane mode.
fn markdown_table_card_wrapped_styles(raw_md: &str) -> TextViewStyles {
    let grid_style = if let Some(tracks) = markdown_table_grid_tracks(raw_md) {
        let col_count = tracks.matches("minmax(").count();
        let min_width = if col_count <= 6 {
            px(0.0)
        } else {
            px((col_count as f32) * 96.0)
        };
        Style::from(
            StyleRefinement::default()
                .w_full()
                .min_w(min_width)
                .border_t(px(0.0))
                .border_l(px(0.0))
                .grid_template_columns(SharedString::from(tracks)),
        )
    } else {
        Style::from(
            StyleRefinement::default()
                .border_t(px(0.0))
                .border_l(px(0.0)),
        )
    };
    TextViewStyles {
        table: Some(PartStyle(Style::from(
            StyleRefinement::default().my(px(0.0)),
        ))),
        table_grid: Some(PartStyle(grid_style)),
        ..Default::default()
    }
}

/// Builds [`TextViewStyles`] for an interactive Markdown table card in unwrapped horizontal-scroll
/// mode, giving each column enough pixel width to avoid mid-word wrapping.
pub(crate) fn markdown_table_unwrapped_styles(raw_md: &str) -> TextViewStyles {
    let grid_style = if let Some((tracks, total_px)) = markdown_table_unwrapped_tracks(raw_md) {
        Style::from(
            StyleRefinement::default()
                .w_full()
                .min_w(px(total_px))
                .border_t(px(0.0))
                .border_l(px(0.0))
                .grid_template_columns(SharedString::from(tracks)),
        )
    } else {
        Style::from(
            StyleRefinement::default()
                .border_t(px(0.0))
                .border_l(px(0.0)),
        )
    };
    TextViewStyles {
        table: Some(PartStyle(Style::from(
            StyleRefinement::default().my(px(0.0)),
        ))),
        table_grid: Some(PartStyle(grid_style)),
        ..Default::default()
    }
}

/// Streaming line-by-line chunk boundary scanner that records exact UTF-8 byte ranges (`Range<u64>`)
/// without ever splitting inside fenced code blocks, `$$...$$`, `\[...\]`, bare LaTeX display
/// environments, or contiguous GFM pipe tables.
struct MarkdownChunkScanner {
    target: usize,
    start_offset: u64,
    offset: u64,
    chunk_start: u64,
    chunk_has_non_ws: bool,
    prev_line_start: u64,
    prev_line_has_pipe: bool,
    had_non_ws_before_prev_line: bool,
    saw_gfm_table: bool,
    in_fence: Option<(char, usize)>,
    in_dollar_block: bool,
    in_bracket_math: bool,
    active_env_end: Option<&'static str>,
    in_table: bool,
    ranges: Vec<Range<u64>>,
}

impl MarkdownChunkScanner {
    fn new(chunk_bytes: usize, start_offset: u64) -> Self {
        Self {
            target: chunk_bytes.max(1024),
            start_offset,
            offset: start_offset,
            chunk_start: start_offset,
            chunk_has_non_ws: false,
            prev_line_start: start_offset,
            prev_line_has_pipe: false,
            had_non_ws_before_prev_line: false,
            saw_gfm_table: false,
            in_fence: None,
            in_dollar_block: false,
            in_bracket_math: false,
            active_env_end: None,
            in_table: false,
            ranges: Vec::new(),
        }
    }

    fn finish(mut self) -> Vec<Range<u64>> {
        let total_len = self.offset.saturating_sub(self.start_offset);
        if total_len == 0 {
            return Vec::new();
        }
        if self.chunk_start < self.offset && self.chunk_has_non_ws {
            self.ranges.push(self.chunk_start..self.offset);
        }
        if self.ranges.is_empty() {
            return Vec::new();
        }
        if total_len <= (self.target.saturating_add(self.target / 3)) as u64 && !self.saw_gfm_table
        {
            return std::iter::once(self.start_offset..self.offset).collect();
        }
        self.ranges
    }
}

/// Result of a single-pass streaming scan of a Markdown file on disk.
pub(crate) struct ScannedMarkdown {
    pub(crate) ranges: Vec<Range<u64>>,
    pub(crate) stats: (usize, usize),
    pub(crate) file_len: u64,
    pub(crate) cancelled: bool,
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if matches!(first, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = s.last() {
        if matches!(last, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn count_words_bytes_fast(bytes: &[u8]) -> usize {
    if bytes.is_ascii() {
        let mut words = 0usize;
        let mut in_word = false;
        for &b in bytes {
            let ws = matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C);
            if !ws && !in_word {
                words += 1;
            }
            in_word = !ws;
        }
        return words;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.split_whitespace().count(),
        Err(_) => String::from_utf8_lossy(bytes).split_whitespace().count(),
    }
}

fn trim_line_end_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&last) = s.last() {
        if last == b'\r' || last == b'\n' {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn bytes_contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn is_thematic_break_bytes(trimmed: &[u8]) -> bool {
    let Some(&first) = trimmed.first() else {
        return false;
    };
    if !matches!(first, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in trimmed {
        if b == first {
            count += 1;
        } else if !b.is_ascii_whitespace() {
            return false;
        }
    }
    count >= 3
}

fn is_gfm_table_separator_bytes(trimmed: &[u8]) -> bool {
    if !trimmed.contains(&b'|') || !trimmed.contains(&b'-') {
        return false;
    }
    let mut inner = trimmed;
    while inner.first() == Some(&b'|') {
        inner = &inner[1..];
    }
    while inner.last() == Some(&b'|') {
        inner = &inner[..inner.len() - 1];
    }
    let inner = trim_ascii_bytes(inner);
    if inner.is_empty() {
        return false;
    }
    let mut cols = 0usize;
    for cell in inner.split(|&b| b == b'|') {
        let mut core = trim_ascii_bytes(cell);
        while core.first() == Some(&b':') {
            core = &core[1..];
        }
        while core.last() == Some(&b':') {
            core = &core[..core.len() - 1];
        }
        if core.is_empty() || !core.iter().all(|&b| b == b'-') {
            return false;
        }
        cols += 1;
    }
    cols >= 2
}

fn detect_opening_fence_bytes(line: &[u8]) -> Option<(char, usize)> {
    let mut i = 0;
    while i < line.len() && line[i].is_ascii_whitespace() {
        i += 1;
    }
    let tstart = &line[i..];
    let &first = tstart.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = tstart.iter().take_while(|&&b| b == first).count();
    if count >= 3 && (first == b'~' || !tstart[count..].contains(&b'`')) {
        Some((first as char, count))
    } else {
        None
    }
}

fn is_closing_fence_bytes(trimmed: &[u8], fch: char, flen: usize) -> bool {
    let fb = fch as u8;
    let leading = trimmed.iter().take_while(|&&b| b == fb).count();
    leading >= flen && trim_ascii_bytes(&trimmed[leading..]).is_empty()
}

impl MarkdownChunkScanner {
    fn push_line_bytes(&mut self, raw_line: &[u8]) {
        let line_start = self.offset;
        self.offset += raw_line.len() as u64;
        let line = trim_line_end_bytes(raw_line);
        let trimmed = trim_ascii_bytes(line);
        let line_has_non_ws = !trimmed.is_empty();
        let at_safe_boundary = self.in_fence.is_none()
            && !self.in_dollar_block
            && !self.in_bracket_math
            && self.active_env_end.is_none();

        if at_safe_boundary {
            if !self.in_table && self.prev_line_has_pipe && is_gfm_table_separator_bytes(trimmed) {
                self.saw_gfm_table = true;
                if self.prev_line_start > self.chunk_start {
                    if self.had_non_ws_before_prev_line {
                        self.ranges.push(self.chunk_start..self.prev_line_start);
                    }
                    self.chunk_start = self.prev_line_start;
                    self.chunk_has_non_ws = true;
                }
                self.in_table = true;
                self.had_non_ws_before_prev_line = self.chunk_has_non_ws;
                self.chunk_has_non_ws = true;
                self.prev_line_start = line_start;
                self.prev_line_has_pipe = true;
                return;
            }
            if self.in_table && (!line_has_non_ws || !trimmed.contains(&b'|')) {
                if line_start > self.chunk_start {
                    if self.chunk_has_non_ws {
                        self.ranges.push(self.chunk_start..line_start);
                    }
                    self.chunk_start = line_start;
                    self.chunk_has_non_ws = false;
                }
                self.in_table = false;
            }
        }

        let first_byte = trimmed.first().copied().unwrap_or(0);
        if at_safe_boundary && !self.in_table && line_start > self.chunk_start {
            let cur_len = (line_start - self.chunk_start) as usize;
            let is_heading = if first_byte == b'#' {
                let mut hashes = 0;
                while hashes < trimmed.len() && trimmed[hashes] == b'#' {
                    hashes += 1;
                }
                trimmed
                    .get(hashes)
                    .is_some_and(|&b| b == b' ' || b == b'\t')
            } else {
                false
            };
            let is_rule =
                matches!(first_byte, b'-' | b'*' | b'_') && is_thematic_break_bytes(trimmed);
            let preferred_break = (is_heading || is_rule) && cur_len >= self.target / 2;
            let blank_break = !line_has_non_ws && cur_len >= (self.target * 2) / 3;
            let hard_break = cur_len >= self.target.saturating_mul(2);
            if preferred_break || blank_break || hard_break {
                if self.chunk_has_non_ws {
                    self.ranges.push(self.chunk_start..line_start);
                }
                self.chunk_start = line_start;
                self.chunk_has_non_ws = false;
            }
        }

        self.had_non_ws_before_prev_line = self.chunk_has_non_ws;
        if line_has_non_ws {
            self.chunk_has_non_ws = true;
        }

        if let Some((fch, flen)) = self.in_fence {
            if is_closing_fence_bytes(trimmed, fch, flen) {
                self.in_fence = None;
            }
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if !self.in_dollar_block
            && !self.in_bracket_math
            && self.active_env_end.is_none()
            && matches!(first_byte, b'`' | b'~')
            && let Some(fence) = detect_opening_fence_bytes(line)
        {
            self.in_fence = Some(fence);
            self.in_table = false;
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if self.in_dollar_block {
            if trimmed.ends_with(b"$$") {
                self.in_dollar_block = false;
            }
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if self.in_bracket_math {
            if bytes_contains_subslice(trimmed, b"\\]") {
                self.in_bracket_math = false;
            }
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if let Some(end_tag) = self.active_env_end {
            if bytes_contains_subslice(trimmed, end_tag.as_bytes()) {
                self.active_env_end = None;
            }
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if first_byte == b'$'
            && let Some(after_open) = trimmed.strip_prefix(b"$$")
        {
            let closed_same_line = trimmed.len() >= 4 && trimmed.ends_with(b"$$");
            if !closed_same_line && !bytes_contains_subslice(after_open, b"$$") {
                self.in_dollar_block = true;
            }
            self.in_table = false;
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if first_byte == b'\\' && trimmed.starts_with(b"\\[") {
            if !bytes_contains_subslice(trimmed, b"\\]") {
                self.in_bracket_math = true;
            }
            self.in_table = false;
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        if first_byte == b'\\'
            && trimmed.starts_with(b"\\begin{")
            && let Some((_, end_tag)) = LATEX_DISPLAY_ENVS
                .iter()
                .copied()
                .find(|(begin, _)| trimmed.starts_with(begin.as_bytes()))
        {
            if !bytes_contains_subslice(trimmed, end_tag.as_bytes()) {
                self.active_env_end = Some(end_tag);
            }
            self.in_table = false;
            self.prev_line_start = line_start;
            self.prev_line_has_pipe = false;
            return;
        }
        self.prev_line_start = line_start;
        self.prev_line_has_pipe = line_has_non_ws && trimmed.contains(&b'|');
    }
}

/// Computes top-level chunk byte ranges (`Range<u64>`) inside `markdown` without copying chunk text.
pub(crate) fn split_markdown_ranges(markdown: &str, chunk_bytes: usize) -> Vec<Range<u64>> {
    let (bom_offset, source) = match markdown.strip_prefix('\u{feff}') {
        Some(rest) => (3u64, rest),
        None => (0u64, markdown),
    };
    if source.trim().is_empty() {
        return Vec::new();
    }
    let target = chunk_bytes.max(1024);
    if source.len() <= target.saturating_add(target / 3) && !chunk_has_gfm_table(source) {
        return std::iter::once(bom_offset..(bom_offset + source.len() as u64)).collect();
    }
    let mut scanner = MarkdownChunkScanner::new(target, bom_offset);
    for raw_line in source.split_inclusive('\n') {
        scanner.push_line_bytes(raw_line.as_bytes());
    }
    scanner.finish()
}

/// Streams `path` in a single 256 KB raw-byte buffered pass, building exact chunk byte ranges
/// (`Range<u64>`) and `(lines, words)` statistics with O(1) working memory regardless of file size.
///
/// When `max_bytes` is `Some(limit)`, stops cleanly at the first line boundary at or after `limit`
/// (Stage-1 instant prefix open). When `cancel` flips to `true`, aborts promptly.
pub(crate) fn scan_markdown_file_streaming_bounded(
    path: &Path,
    chunk_bytes: usize,
    max_bytes: Option<u64>,
    cancel: Option<&AtomicBool>,
) -> io::Result<ScannedMarkdown> {
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0u8; STREAMING_READ_BUF_BYTES];
    let mut carry: Vec<u8> = Vec::new();
    let mut scanner: Option<MarkdownChunkScanner> = None;
    let mut lines = 0usize;
    let mut words = 0usize;
    let mut total_bytes = 0u64;
    let mut cancelled = false;
    let mut stopped_at_limit = false;

    let mut feed_line = |raw: &[u8]| -> bool {
        let slice = if total_bytes == 0 {
            if let Some(stripped) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
                scanner = Some(MarkdownChunkScanner::new(chunk_bytes, 3));
                stripped
            } else {
                scanner = Some(MarkdownChunkScanner::new(chunk_bytes, 0));
                raw
            }
        } else {
            raw
        };
        total_bytes += raw.len() as u64;
        lines += 1;
        words += count_words_bytes_fast(slice);
        if let Some(sc) = scanner.as_mut() {
            sc.push_line_bytes(slice);
        }
        max_bytes.is_some_and(|limit| total_bytes >= limit)
    };

    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            cancelled = true;
            break;
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let data = &buf[..n];
        let mut cursor = 0usize;

        if !carry.is_empty() {
            if let Some(nl) = data.iter().position(|&b| b == b'\n') {
                carry.extend_from_slice(&data[..=nl]);
                let hit_limit = feed_line(&carry);
                carry.clear();
                cursor = nl + 1;
                if hit_limit {
                    stopped_at_limit = true;
                    break;
                }
            } else {
                carry.extend_from_slice(data);
                continue;
            }
        }

        while cursor < data.len() {
            let rem = &data[cursor..];
            if let Some(nl) = rem.iter().position(|&b| b == b'\n') {
                let line = &rem[..=nl];
                let hit_limit = feed_line(line);
                cursor += nl + 1;
                if hit_limit {
                    stopped_at_limit = true;
                    break;
                }
            } else {
                carry.extend_from_slice(rem);
                break;
            }
        }
        if stopped_at_limit {
            break;
        }
    }

    if !cancelled && !stopped_at_limit && !carry.is_empty() {
        let _ = feed_line(&carry);
    }

    let ranges = if cancelled {
        Vec::new()
    } else {
        scanner.map_or_else(Vec::new, MarkdownChunkScanner::finish)
    };
    Ok(ScannedMarkdown {
        ranges,
        stats: (lines, words),
        file_len: total_bytes,
        cancelled,
    })
}

/// Streams the entire file at `path` in a single 256 KB buffered pass.
#[cfg(test)]
pub(crate) fn scan_markdown_file_streaming(
    path: &Path,
    chunk_bytes: usize,
) -> io::Result<ScannedMarkdown> {
    scan_markdown_file_streaming_bounded(path, chunk_bytes, None, None)
}

/// Splits `markdown` into clean top-level slices (~`chunk_bytes` each) without ever splitting
/// inside fenced code blocks, `$$...$$` display math, `\[...\]` display math, bare LaTeX display
/// environments (`\begin{align}...\end{align}`, etc.), or contiguous GFM pipe tables.
///
/// Standalone GFM pipe tables are isolated into their own chunks so prose paragraphs keep a
/// comfortable reading width while wide tables automatically expand to use the full pane width.
#[cfg(test)]
pub(crate) fn split_markdown_for_reader(markdown: &str, chunk_bytes: usize) -> Vec<&str> {
    split_markdown_ranges(markdown, chunk_bytes)
        .into_iter()
        .filter_map(|r| markdown.get(r.start as usize..r.end as usize))
        .collect()
}

/// Splits `markdown` into clean ~6 KB top-level chunks and normalizes bare LaTeX math
/// environments (`\begin{align}...\end{align}`) into `$$...$$` blocks for RaTeX.
#[cfg(test)]
pub(crate) fn chunk_markdown_for_view(markdown: &str) -> Vec<SharedString> {
    if markdown.trim().is_empty() {
        return Vec::new();
    }
    split_markdown_for_reader(markdown, VIRTUAL_CHUNK_BYTES)
        .into_iter()
        .map(|slice| SharedString::from(normalize_latex_environments(slice)))
        .collect()
}

fn normalize_latex_environments_cow(chunk: &str) -> Cow<'_, str> {
    if !chunk.contains("\\begin{") {
        Cow::Borrowed(chunk)
    } else {
        Cow::Owned(normalize_latex_environments(chunk))
    }
}

/// Wraps bare top-level LaTeX display environments (`\begin{align}`, `\begin{equation}`,
/// `\begin{gather}`, and their starred forms) in `$$...$$` so NSH's RaTeX math parser
/// renders them cleanly while leaving fenced code blocks and existing `$$...$$` untouched.
pub(crate) fn normalize_latex_environments(chunk: &str) -> String {
    if !chunk.contains("\\begin{") {
        return chunk.to_owned();
    }
    let mut out = String::with_capacity(chunk.len() + 32);
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_dollar_block = false;
    let mut active_end: Option<&'static str> = None;

    for raw_line in chunk.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();

        if let Some((fch, flen)) = in_fence {
            out.push_str(raw_line);
            if is_closing_fence_line(trimmed, fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if active_end.is_none()
            && !in_dollar_block
            && let Some(fence) = detect_opening_fence(line)
        {
            in_fence = Some(fence);
            out.push_str(raw_line);
            continue;
        }
        if in_dollar_block {
            out.push_str(raw_line);
            if trimmed.ends_with("$$") {
                in_dollar_block = false;
            }
            continue;
        }
        if active_end.is_none()
            && let Some(after_open) = trimmed.strip_prefix("$$")
        {
            let closed_same_line = trimmed.len() >= 4 && trimmed.ends_with("$$");
            if !closed_same_line && !after_open.contains("$$") {
                in_dollar_block = true;
            }
            out.push_str(raw_line);
            continue;
        }
        if let Some(end_tag) = active_end {
            out.push_str(raw_line);
            if trimmed.contains(end_tag) {
                if !raw_line.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("$$\n");
                active_end = None;
            }
            continue;
        }
        if trimmed.starts_with("\\begin{")
            && let Some((_, end_tag)) = LATEX_DISPLAY_ENVS
                .iter()
                .copied()
                .find(|(begin, _)| trimmed.starts_with(begin))
        {
            out.push_str("$$\n");
            out.push_str(raw_line);
            if trimmed.contains(end_tag) {
                if !raw_line.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("$$\n");
            } else {
                active_end = Some(end_tag);
            }
            continue;
        }
        out.push_str(raw_line);
    }
    if active_end.is_some() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("$$\n");
    }
    out
}

/// Atomically writes `bytes` to `path` via a unique sibling `.tmp` file (`create_new`, `sync_all`,
/// then rename with brief Windows `PermissionDenied` retries). Never falls back to truncating
/// `path` in place so disk-full or permission errors preserve existing file contents.
fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document");
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }

    let mut last_err = None;
    for attempt in 0..5u8 {
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt < 4 =>
            {
                last_err = Some(err);
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }
    let _ = fs::remove_file(&temp);
    Err(last_err.expect("rename loop exited without error"))
}

/// Full native Markdown panel mounted inside a pane whenever the active tab is `.md` / `.markdown`.
pub(crate) fn markdown_panel(state: MarkdownState, reading: Reading) -> impl IntoElement {
    let live = reading.live();
    let mode = move || state.mode();
    // Mount the rope editor lazily on first entry into Edit or Split, then keep both editor and
    // reader alive inside `h_resizable` panels so toggling Read <-> Split <-> Edit preserves undo
    // history, caret position, and reader scroll offset.
    let editor_mounted = signal(untracked(mode) != MarkdownMode::Read);
    effect(move || {
        if mode() != MarkdownMode::Read && !untracked(|| editor_mounted.get()) {
            editor_mounted.set(true);
        }
    });
    view()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .overflow_hidden()
        .bg(move || theme().background)
        .child(when(
            move || state.load_error.with(Option::is_some),
            move || {
                view().px_4().py_2().bg(move || theme().destructive).child(
                    text(move || state.load_error.get().unwrap_or_default())
                        .text_size(px(12.5))
                        .text_color(move || theme().primary_foreground),
                )
            },
        ))
        .child(when(
            move || {
                state.load_error.with(Option::is_none)
                    && state.read_only_notice.with(Option::is_some)
            },
            move || {
                view()
                    .px_4()
                    .py_2()
                    .bg(move || theme().accent)
                    .border_b_1()
                    .border_b_color(move || theme().border)
                    .child(
                        text(move || state.read_only_notice.get().unwrap_or_default())
                            .text_size(px(12.5))
                            .text_color(move || theme().accent_foreground),
                    )
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    h_resizable()
                        .handle_class("bg-border hover:bg-ring active:bg-ring")
                        .child(
                            resizable_panel()
                                .visible(move || mode() != MarkdownMode::Read)
                                .min_size(px(220.0))
                                .child(when(editor_mounted, move || markdown_editor(state, live))),
                        )
                        .child(
                            resizable_panel()
                                .visible(move || mode() != MarkdownMode::Edit)
                                .min_size(px(240.0))
                                .child(markdown_reader(state, reading)),
                        ),
                ),
        )
}

/// Number of visual rows for `chunk_count` sections under `layout` in O(1) with zero allocation.
pub(crate) fn layout_row_count(chunk_count: usize, layout: MarkdownLayout) -> usize {
    if chunk_count == 0 {
        return 0;
    }
    match layout {
        MarkdownLayout::Single => chunk_count,
        MarkdownLayout::Facing => chunk_count.div_ceil(2),
        MarkdownLayout::Book => 1 + chunk_count.saturating_sub(1).div_ceil(2),
        MarkdownLayout::Grid => chunk_count.div_ceil(3),
    }
}

/// Maps `(row_idx, slot)` to the chunk index under `layout` in O(1) with zero allocation.
pub(crate) fn layout_row_chunk(
    chunk_count: usize,
    layout: MarkdownLayout,
    row_idx: usize,
    slot: usize,
) -> Option<usize> {
    if chunk_count == 0 {
        return None;
    }
    let idx = match layout {
        MarkdownLayout::Single => (slot == 0).then_some(row_idx)?,
        MarkdownLayout::Facing => (slot < 2).then_some(row_idx.checked_mul(2)? + slot)?,
        MarkdownLayout::Book => {
            if row_idx == 0 {
                (slot == 0).then_some(0)?
            } else {
                (slot < 2).then_some(1 + (row_idx - 1).checked_mul(2)? + slot)?
            }
        }
        MarkdownLayout::Grid => (slot < 3).then_some(row_idx.checked_mul(3)? + slot)?,
    };
    (idx < chunk_count).then_some(idx)
}

/// Groups `chunk_count` sections into visual rows for `layout`:
/// - [`MarkdownLayout::Single`]: 1 section per row (`Ctrl+6`)
/// - [`MarkdownLayout::Facing`]: 2 side-by-side pages per row (`Ctrl+7`)
/// - [`MarkdownLayout::Book`]: cover page (`0`) alone, then 2-page facing spreads (`Ctrl+8`)
/// - [`MarkdownLayout::Grid`]: 3-column multi-page grid (`Ctrl+9`)
#[cfg(test)]
pub(crate) fn layout_rows(chunk_count: usize, layout: MarkdownLayout) -> Vec<Vec<usize>> {
    if chunk_count == 0 {
        return Vec::new();
    }
    match layout {
        MarkdownLayout::Single => (0..chunk_count).map(|i| vec![i]).collect(),
        MarkdownLayout::Facing => (0..chunk_count)
            .step_by(2)
            .map(|i| (i..(i + 2).min(chunk_count)).collect())
            .collect(),
        MarkdownLayout::Book => {
            let mut rows = Vec::with_capacity(1 + chunk_count / 2);
            rows.push(vec![0]);
            for i in (1..chunk_count).step_by(2) {
                rows.push((i..(i + 2).min(chunk_count)).collect());
            }
            rows
        }
        MarkdownLayout::Grid => (0..chunk_count)
            .step_by(3)
            .map(|i| (i..(i + 3).min(chunk_count)).collect())
            .collect(),
    }
}

/// CSS text alignment parsed from a user stylesheet for the native Markdown view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CssTextAlign {
    Left,
    Center,
    Right,
    Justify,
}

/// Subset of user stylesheet rules (`.css`) applied natively to the Markdown `TextView` reader.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MarkdownUserCss {
    pub(crate) body_font: Option<SharedString>,
    pub(crate) mono_font: Option<SharedString>,
    pub(crate) body_size_px: Option<f32>,
    pub(crate) line_height_multiple: Option<f32>,
    pub(crate) text_color: Option<[u8; 3]>,
    pub(crate) bg_color: Option<[u8; 3]>,
    pub(crate) heading_color: Option<[u8; 3]>,
    pub(crate) body_align: Option<CssTextAlign>,
    pub(crate) para_align: Option<CssTextAlign>,
    pub(crate) table_align: Option<CssTextAlign>,
    pub(crate) max_width_px: Option<f32>,
    pub(crate) page_margins_pt: ecclesia_core::formats::ReflowMargins,
}

fn parse_css_color(raw: &str) -> Option<[u8; 3]> {
    let val = raw.trim().trim_end_matches("!important").trim();
    if let Some(rgb) = parse_hex(val) {
        return Some(rgb);
    }
    if let Some(short) = val.strip_prefix('#')
        && short.len() == 3
        && short.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let b = short.as_bytes();
        let expanded = format!(
            "#{}{}{}{}{}{}",
            b[0] as char, b[0] as char, b[1] as char, b[1] as char, b[2] as char, b[2] as char
        );
        return parse_hex(&expanded);
    }
    match val.to_ascii_lowercase().as_str() {
        "black" => Some([0x00, 0x00, 0x00]),
        "white" => Some([0xff, 0xff, 0xff]),
        "gray" | "grey" => Some([0x80, 0x80, 0x80]),
        "navy" => Some([0x00, 0x00, 0x80]),
        "darkred" => Some([0x8b, 0x00, 0x00]),
        "darkgreen" => Some([0x00, 0x64, 0x00]),
        "darkblue" => Some([0x00, 0x00, 0x8b]),
        "ivory" => Some([0xff, 0xff, 0xf0]),
        "linen" => Some([0xfa, 0xf0, 0xe6]),
        "beige" => Some([0xf5, 0xf5, 0xdc]),
        _ => None,
    }
}

fn parse_css_length_px(raw: &str, base_px: f32) -> Option<f32> {
    let val = raw.trim().trim_end_matches("!important").trim();
    if let Some(v) = val
        .strip_suffix("rem")
        .and_then(|n| n.trim().parse::<f32>().ok())
    {
        return (v.is_finite() && v > 0.0).then_some(v * base_px);
    }
    if let Some(v) = val
        .strip_suffix("em")
        .and_then(|n| n.trim().parse::<f32>().ok())
    {
        return (v.is_finite() && v > 0.0).then_some(v * base_px);
    }
    if let Some(v) = val
        .strip_suffix('%')
        .and_then(|n| n.trim().parse::<f32>().ok())
    {
        return (v.is_finite() && v > 0.0).then_some(base_px * (v / 100.0));
    }
    ecclesia_core::formats::parse_length_to_points(val, ecclesia_core::formats::LengthUnit::Px)
        .map(|pt| pt * (96.0 / 72.0))
}

fn parse_css_font_family(raw: &str) -> Option<SharedString> {
    let val = raw.trim().trim_end_matches("!important").trim();
    let first = val.split(',').next()?.trim();
    let unquoted = first.trim_matches(|c| c == '"' || c == '\'').trim();
    if unquoted.is_empty()
        || matches!(
            unquoted.to_ascii_lowercase().as_str(),
            "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
        )
    {
        return None;
    }
    Some(SharedString::from(unquoted.to_owned()))
}

fn parse_css_align(raw: &str) -> Option<CssTextAlign> {
    match raw
        .trim()
        .trim_end_matches("!important")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "left" | "start" => Some(CssTextAlign::Left),
        "center" => Some(CssTextAlign::Center),
        "right" | "end" => Some(CssTextAlign::Right),
        "justify" => Some(CssTextAlign::Justify),
        _ => None,
    }
}

fn parse_css_margin_shorthand(raw: &str, out: &mut ecclesia_core::formats::ReflowMargins) {
    let cleaned = raw.trim().trim_end_matches("!important").trim();
    let tokens: Vec<Option<f32>> = cleaned
        .split_whitespace()
        .take(4)
        .map(|tok| {
            ecclesia_core::formats::parse_margin_to_points(
                tok,
                ecclesia_core::formats::LengthUnit::Px,
            )
        })
        .collect();
    match tokens.as_slice() {
        [Some(a)] => {
            out.top_pt = Some(*a);
            out.right_pt = Some(*a);
            out.bottom_pt = Some(*a);
            out.left_pt = Some(*a);
        }
        [v, h] => {
            if v.is_some() {
                out.top_pt = *v;
                out.bottom_pt = *v;
            }
            if h.is_some() {
                out.right_pt = *h;
                out.left_pt = *h;
            }
        }
        [t, h, b] => {
            if t.is_some() {
                out.top_pt = *t;
            }
            if h.is_some() {
                out.right_pt = *h;
                out.left_pt = *h;
            }
            if b.is_some() {
                out.bottom_pt = *b;
            }
        }
        [t, r, b, l] => {
            if t.is_some() {
                out.top_pt = *t;
            }
            if r.is_some() {
                out.right_pt = *r;
            }
            if b.is_some() {
                out.bottom_pt = *b;
            }
            if l.is_some() {
                out.left_pt = *l;
            }
        }
        _ => {}
    }
}

/// Parses common typography, color, alignment, width, and margin rules from a user `.css` file so
/// custom stylesheets take immediate visual effect in the native Markdown reader.
pub(crate) fn parse_markdown_user_css(css: &str) -> MarkdownUserCss {
    let mut stripped = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        stripped.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    stripped.push_str(rest);

    let mut out = MarkdownUserCss::default();
    let mut cursor = stripped.as_str();
    while let Some(open) = cursor.find('{') {
        let sel_str = cursor[..open].trim();
        let after_open = &cursor[open + 1..];
        let Some(close) = after_open.find('}') else {
            break;
        };
        let body = &after_open[..close];
        cursor = &after_open[close + 1..];

        let selectors: Vec<String> = sel_str
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let is_page = selectors
            .iter()
            .any(|s| s == "@page" || s.starts_with("@page "));
        let is_body = selectors
            .iter()
            .any(|s| matches!(s.as_str(), "body" | "html" | "*" | ":root"));
        let is_para = selectors
            .iter()
            .any(|s| matches!(s.as_str(), "p" | "li" | "blockquote" | "div"));
        let is_table = selectors
            .iter()
            .any(|s| matches!(s.as_str(), "td" | "th" | "table"));
        let is_code = selectors
            .iter()
            .any(|s| matches!(s.as_str(), "code" | "pre" | "pre code" | "tt" | "kbd"));
        let is_heading = selectors
            .iter()
            .any(|s| matches!(s.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"));

        for decl in body.split(';') {
            let Some((raw_prop, raw_val)) = decl.split_once(':') else {
                continue;
            };
            let prop = raw_prop.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            if val.is_empty() {
                continue;
            }
            match prop.as_str() {
                "font-family" => {
                    if let Some(fam) = parse_css_font_family(val) {
                        if is_code {
                            out.mono_font = Some(fam.clone());
                        }
                        if is_body || is_para {
                            out.body_font = Some(fam);
                        }
                    }
                }
                "font-size" if is_body || is_para => {
                    if let Some(px_val) = parse_css_length_px(val, 16.0) {
                        out.body_size_px = Some(px_val.clamp(10.0, 48.0));
                    }
                }
                "line-height" if is_body || is_para => {
                    let cleaned = val.trim_end_matches("!important").trim();
                    if let Ok(mult) = cleaned.parse::<f32>()
                        && mult.is_finite()
                        && (1.0..=3.0).contains(&mult)
                    {
                        out.line_height_multiple = Some(mult);
                    }
                }
                "color" => {
                    if let Some(rgb) = parse_css_color(val) {
                        if is_heading {
                            out.heading_color = Some(rgb);
                        }
                        if is_body || is_para {
                            out.text_color = Some(rgb);
                        }
                    }
                }
                "background-color" | "background" if is_body => {
                    if let Some(rgb) = parse_css_color(val) {
                        out.bg_color = Some(rgb);
                    }
                }
                "text-align" => {
                    if let Some(align) = parse_css_align(val) {
                        if is_body {
                            out.body_align = Some(align);
                        }
                        if is_para {
                            out.para_align = Some(align);
                        }
                        if is_table {
                            out.table_align = Some(align);
                        }
                    }
                }
                "max-width" if is_body || is_para => {
                    if let Some(mw) = parse_css_length_px(val, 16.0) {
                        out.max_width_px = Some(mw.clamp(320.0, 2400.0));
                    }
                }
                "margin" if is_page || is_body => {
                    parse_css_margin_shorthand(val, &mut out.page_margins_pt);
                }
                "margin-top" if is_page || is_body => {
                    let cleaned = val.trim_end_matches("!important").trim();
                    if let Some(pt) = ecclesia_core::formats::parse_margin_to_points(
                        cleaned,
                        ecclesia_core::formats::LengthUnit::Px,
                    ) {
                        out.page_margins_pt.top_pt = Some(pt);
                    }
                }
                "margin-right" if is_page || is_body => {
                    let cleaned = val.trim_end_matches("!important").trim();
                    if let Some(pt) = ecclesia_core::formats::parse_margin_to_points(
                        cleaned,
                        ecclesia_core::formats::LengthUnit::Px,
                    ) {
                        out.page_margins_pt.right_pt = Some(pt);
                    }
                }
                "margin-bottom" if is_page || is_body => {
                    let cleaned = val.trim_end_matches("!important").trim();
                    if let Some(pt) = ecclesia_core::formats::parse_margin_to_points(
                        cleaned,
                        ecclesia_core::formats::LengthUnit::Px,
                    ) {
                        out.page_margins_pt.bottom_pt = Some(pt);
                    }
                }
                "margin-left" if is_page || is_body => {
                    let cleaned = val.trim_end_matches("!important").trim();
                    if let Some(pt) = ecclesia_core::formats::parse_margin_to_points(
                        cleaned,
                        ecclesia_core::formats::LengthUnit::Px,
                    ) {
                        out.page_margins_pt.left_pt = Some(pt);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Inserts Unicode soft hyphens (`\u{00AD}`) into Markdown prose words using MuPDF's Typst-parity
/// Liang-Knuth hyphenator while leaving code blocks, inline code, LaTeX math, HTML tags, URLs,
/// link targets, headings, and table separators untouched.
pub(crate) fn hyphenate_markdown_prose(chunk: &str) -> String {
    let mut out = String::with_capacity(chunk.len() + chunk.len() / 8);
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_dollar_block = false;
    let mut in_bracket_math = false;
    let mut active_env_end: Option<&'static str> = None;

    for raw_line in chunk.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let line_ending = &raw_line[line.len()..];
        let trimmed = line.trim();

        if let Some((fch, flen)) = in_fence {
            out.push_str(raw_line);
            if is_closing_fence_line(trimmed, fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if !in_dollar_block
            && !in_bracket_math
            && active_env_end.is_none()
            && let Some(fence) = detect_opening_fence(line)
        {
            in_fence = Some(fence);
            out.push_str(raw_line);
            continue;
        }
        if in_dollar_block {
            out.push_str(raw_line);
            if trimmed == "$$" || trimmed.ends_with("$$") {
                in_dollar_block = false;
            }
            continue;
        }
        if trimmed == "$$" || (trimmed.starts_with("$$") && !trimmed[2..].contains("$$")) {
            in_dollar_block = true;
            out.push_str(raw_line);
            continue;
        }
        if in_bracket_math {
            out.push_str(raw_line);
            if trimmed.contains("\\]") {
                in_bracket_math = false;
            }
            continue;
        }
        if trimmed.starts_with("\\[") && !trimmed.contains("\\]") {
            in_bracket_math = true;
            out.push_str(raw_line);
            continue;
        }
        if let Some(end_tag) = active_env_end {
            out.push_str(raw_line);
            if trimmed.contains(end_tag) {
                active_env_end = None;
            }
            continue;
        }
        if let Some(&(_, end_tag)) = LATEX_DISPLAY_ENVS
            .iter()
            .find(|&&(open, _)| trimmed.starts_with(open))
        {
            if !trimmed.contains(end_tag) {
                active_env_end = Some(end_tag);
            }
            out.push_str(raw_line);
            continue;
        }

        let is_heading = trimmed.starts_with('#')
            && trimmed
                .trim_start_matches('#')
                .starts_with(char::is_whitespace);
        if is_heading || is_gfm_table_separator(trimmed) || is_thematic_break(trimmed) {
            out.push_str(raw_line);
            continue;
        }

        hyphenate_inline_markdown_line(line, &mut out);
        out.push_str(line_ending);
    }
    out
}

fn hyphenate_inline_markdown_line(line: &str, out: &mut String) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let rest = &line[i..];

        // Inline code spans: match exact backtick run length.
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let after_open = i + tick_count;
            let mut j = after_open;
            let mut found_end = None;
            while j < len {
                if bytes[j] == b'`' {
                    let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    if run == tick_count {
                        found_end = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            let end = found_end.unwrap_or(len);
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }

        // Inline math `$...$` or `$$...$$`.
        if bytes[i] == b'$' {
            let delim_len = if i + 1 < len && bytes[i + 1] == b'$' {
                2
            } else {
                1
            };
            let delim = &line[i..i + delim_len];
            if let Some(rel) = line[i + delim_len..].find(delim) {
                let end = i + delim_len + rel + delim_len;
                out.push_str(&line[i..end]);
                i = end;
            } else {
                out.push_str(delim);
                i += delim_len;
            }
            continue;
        }

        // Inline LaTeX `\(...\)`, `\[...\]`, or backslash command `\cmd`.
        if bytes[i] == b'\\' && i + 1 < len {
            let next = bytes[i + 1];
            if next == b'('
                && let Some(rel) = line[i + 2..].find("\\)")
            {
                let end = i + 2 + rel + 2;
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
            if next == b'['
                && let Some(rel) = line[i + 2..].find("\\]")
            {
                let end = i + 2 + rel + 2;
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
            let mut j = i + 1;
            if bytes[j].is_ascii_alphabetic() {
                while j < len && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
            } else {
                j += line[j..].chars().next().map_or(1, char::len_utf8);
            }
            out.push_str(&line[i..j]);
            i = j;
            continue;
        }

        // Markdown link/image destination `](...)`.
        if bytes[i] == b']' && i + 1 < len && bytes[i + 1] == b'(' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < len && depth > 0 {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            out.push_str(&line[i..j]);
            i = j;
            continue;
        }

        // HTML tags or autolinks `<...>`.
        if bytes[i] == b'<'
            && let Some(rel) = line[i + 1..].find('>')
        {
            let end = i + 1 + rel + 1;
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }

        // Bare URLs.
        if rest.starts_with("http://")
            || rest.starts_with("https://")
            || rest.starts_with("mailto:")
            || rest.starts_with("ftp://")
        {
            let mut j = i;
            while j < len
                && !bytes[j].is_ascii_whitespace()
                && !matches!(bytes[j], b')' | b']' | b'>')
            {
                j += 1;
            }
            out.push_str(&line[i..j]);
            i = j;
            continue;
        }

        // Plain ASCII alphabetic prose word.
        if bytes[i].is_ascii_alphabetic() {
            let prev_is_ident = i > 0 && (bytes[i - 1] == b'_' || bytes[i - 1].is_ascii_digit());
            let mut j = i;
            while j < len && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let next_is_ident = j < len && (bytes[j] == b'_' || bytes[j].is_ascii_digit());
            let word = &line[i..j];
            let all_caps = word.bytes().all(|b| b.is_ascii_uppercase());
            if word.len() >= 5 && !prev_is_ident && !next_is_ident && !all_caps {
                out.push_str(&ecclesia_mupdf::hyphenate_word(word));
            } else {
                out.push_str(word);
            }
            i = j;
            continue;
        }

        let ch = rest.chars().next().expect("non-empty slice");
        out.push(ch);
        i += ch.len_utf8();
    }
}

fn apply_text_align(s: StyleRefinement, align: Option<CssTextAlign>) -> StyleRefinement {
    match align {
        Some(CssTextAlign::Left) => s.text_left(),
        Some(CssTextAlign::Center) => s.text_center(),
        Some(CssTextAlign::Right) => s.text_right(),
        Some(CssTextAlign::Justify) => s.text_justify(),
        None => s,
    }
}

fn chunk_table_column_count(chunk: &str) -> usize {
    markdown_table_grid_tracks(chunk).map_or(0, |tracks| tracks.matches("minmax(").count())
}

fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        let (from, to) = (f32::from(a[i]), f32::from(b[i]));
        (from + (to - from) * t).round().clamp(0.0, 255.0) as u8
    })
}

fn rgb_to_hsla(c: [u8; 3]) -> Hsla {
    let value = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
    Hsla::from(rgb(value))
}

/// Wraps an explicit RGB color as a single-polarity `AdaptiveColor` so outer app `color_scheme`
/// changes never invert colors that belong to the Markdown paper surface.
fn rgb_to_adaptive(c: [u8; 3]) -> AdaptiveColor {
    AdaptiveColor::from(rgb_to_hsla(c))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeTokenKind {
    Comment,
    StringLit,
    Number,
    Keyword,
    TypeName,
    Function,
}

/// Complete surface-derived color system for the native Markdown reader.
///
/// Every token (links, list markers, blockquotes, borders, code blocks, tables, alerts, task
/// checkboxes, and cross-polarity syntax highlights) is derived strictly from the active Markdown
/// paper and ink so cross-polarity combinations (such as a dark App theme with a light Reading
/// theme, or a light App theme with a dark Reading theme) remain fully legible and WCAG AA safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MarkdownSurfacePalette {
    pub(crate) is_dark: bool,
    pub(crate) paper: [u8; 3],
    pub(crate) ink: [u8; 3],
    pub(crate) heading_ink: [u8; 3],
    pub(crate) muted_ink: [u8; 3],
    pub(crate) blockquote_ink: [u8; 3],
    pub(crate) link: [u8; 3],
    pub(crate) on_link: [u8; 3],
    pub(crate) surface_muted: [u8; 3],
    pub(crate) code_pill_bg: [u8; 3],
    pub(crate) border: [u8; 3],
    pub(crate) strong_border: [u8; 3],
    pub(crate) sheet_backdrop: [u8; 3],
    pub(crate) highlight_bg: [u8; 3],
    pub(crate) alert_note: [u8; 3],
    pub(crate) alert_tip: [u8; 3],
    pub(crate) alert_important: [u8; 3],
    pub(crate) alert_warning: [u8; 3],
    pub(crate) alert_caution: [u8; 3],
    pub(crate) syntax_comment: [u8; 3],
    pub(crate) syntax_string: [u8; 3],
    pub(crate) syntax_number: [u8; 3],
    pub(crate) syntax_keyword: [u8; 3],
    pub(crate) syntax_type: [u8; 3],
    pub(crate) syntax_function: [u8; 3],
}

impl MarkdownSurfacePalette {
    pub(crate) fn from_paper_ink(
        paper: [u8; 3],
        ink: [u8; 3],
        explicit_link: Option<[u8; 3]>,
        heading_override: Option<[u8; 3]>,
    ) -> Self {
        let is_dark = rgb_is_dark(paper);
        let lift_dark = |c: [u8; 3], min_ch: u8| -> [u8; 3] {
            if is_dark {
                [c[0].max(min_ch), c[1].max(min_ch), c[2].max(min_ch)]
            } else {
                c
            }
        };

        let surface_muted = if is_dark {
            lift_dark(mix_rgb(paper, ink, 0.065), 20)
        } else {
            mix_rgb(paper, ink, 0.045)
        };
        let code_pill_bg = if is_dark {
            lift_dark(mix_rgb(paper, ink, 0.10), 26)
        } else {
            mix_rgb(paper, ink, 0.075)
        };
        let border = if is_dark {
            lift_dark(mix_rgb(paper, ink, 0.20), 42)
        } else {
            mix_rgb(paper, ink, 0.16)
        };
        let strong_border = if is_dark {
            lift_dark(mix_rgb(paper, ink, 0.28), 58)
        } else {
            mix_rgb(paper, ink, 0.24)
        };

        let muted_ink =
            crate::theme::readable(mix_rgb(ink, paper, 0.30), &[paper, surface_muted], ink);
        let blockquote_ink = crate::theme::readable(mix_rgb(ink, paper, 0.18), &[paper], ink);

        let raw_link = explicit_link.unwrap_or(if is_dark {
            [0x8a, 0xb4, 0xf8]
        } else {
            [0x09, 0x69, 0xda]
        });
        let link = crate::theme::readable(raw_link, &[paper, surface_muted], ink);
        let on_link =
            if wcag_contrast(link, [0xff, 0xff, 0xff]) >= wcag_contrast(link, [0x11, 0x11, 0x11]) {
                [0xff, 0xff, 0xff]
            } else {
                [0x11, 0x11, 0x11]
            };

        let heading_ink =
            heading_override.map_or(ink, |c| crate::theme::readable(c, &[paper], ink));

        let sheet_backdrop = if is_dark {
            if paper[0].max(paper[1]).max(paper[2]) < 20 {
                [18, 18, 18]
            } else {
                mix_rgb(paper, [0, 0, 0], 0.28)
            }
        } else {
            mix_rgb(paper, ink, 0.075)
        };

        let highlight_bg = if is_dark {
            [0xa1, 0x62, 0x07]
        } else {
            [0xfd, 0xe0, 0x47]
        };

        let (raw_note, raw_tip, raw_important, raw_warning, raw_caution) = if is_dark {
            (
                [0x58, 0xa6, 0xff],
                [0x3f, 0xb9, 0x50],
                [0xb3, 0x92, 0xf0],
                [0xe3, 0xb3, 0x41],
                [0xf8, 0x51, 0x49],
            )
        } else {
            (
                [0x09, 0x69, 0xda],
                [0x1a, 0x7f, 0x37],
                [0x82, 0x50, 0xdf],
                [0x9a, 0x67, 0x00],
                [0xcf, 0x22, 0x2e],
            )
        };
        let alert_note = crate::theme::readable(raw_note, &[paper], ink);
        let alert_tip = crate::theme::readable(raw_tip, &[paper], ink);
        let alert_important = crate::theme::readable(raw_important, &[paper], ink);
        let alert_warning = crate::theme::readable(raw_warning, &[paper], ink);
        let alert_caution = crate::theme::readable(raw_caution, &[paper], ink);

        let (raw_comment, raw_string, raw_number, raw_keyword, raw_type, raw_function) = if is_dark
        {
            (
                [0x8b, 0x94, 0x9e],
                [0xa5, 0xd6, 0xff],
                [0x79, 0xc0, 0xff],
                [0xff, 0x7b, 0x72],
                [0xd2, 0xa8, 0xff],
                [0xff, 0xa6, 0x57],
            )
        } else {
            (
                [0x57, 0x60, 0x6a],
                [0x0a, 0x30, 0x69],
                [0x05, 0x50, 0xae],
                [0xcf, 0x22, 0x2e],
                [0x82, 0x50, 0xdf],
                [0x95, 0x38, 0x00],
            )
        };
        let syntax_comment = crate::theme::readable(raw_comment, &[surface_muted], ink);
        let syntax_string = crate::theme::readable(raw_string, &[surface_muted], ink);
        let syntax_number = crate::theme::readable(raw_number, &[surface_muted], ink);
        let syntax_keyword = crate::theme::readable(raw_keyword, &[surface_muted], ink);
        let syntax_type = crate::theme::readable(raw_type, &[surface_muted], ink);
        let syntax_function = crate::theme::readable(raw_function, &[surface_muted], ink);

        Self {
            is_dark,
            paper,
            ink,
            heading_ink,
            muted_ink,
            blockquote_ink,
            link,
            on_link,
            surface_muted,
            code_pill_bg,
            border,
            strong_border,
            sheet_backdrop,
            highlight_bg,
            alert_note,
            alert_tip,
            alert_important,
            alert_warning,
            alert_caution,
            syntax_comment,
            syntax_string,
            syntax_number,
            syntax_keyword,
            syntax_type,
            syntax_function,
        }
    }

    fn paper_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.paper)
    }

    fn ink_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.ink)
    }

    fn heading_ink_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.heading_ink)
    }

    fn muted_ink_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.muted_ink)
    }

    fn blockquote_ink_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.blockquote_ink)
    }

    fn link_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.link)
    }

    fn link_underline_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.link).opacity(0.45)
    }

    fn on_link_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.on_link)
    }

    fn surface_muted_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.surface_muted)
    }

    fn code_pill_bg_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.code_pill_bg)
    }

    fn border_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.border)
    }

    fn strong_border_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.strong_border)
    }

    fn sheet_backdrop_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.sheet_backdrop)
    }

    fn highlight_bg_color(self) -> AdaptiveColor {
        rgb_to_adaptive(self.highlight_bg).opacity(if self.is_dark { 0.42 } else { 0.40 })
    }

    fn alert_border_color(self, accent: [u8; 3]) -> AdaptiveColor {
        rgb_to_adaptive(accent).opacity(if self.is_dark { 0.40 } else { 0.32 })
    }

    fn alert_bg_color(self, accent: [u8; 3]) -> AdaptiveColor {
        rgb_to_adaptive(accent).opacity(if self.is_dark { 0.12 } else { 0.08 })
    }

    pub(crate) fn syntax_rgb(self, kind: CodeTokenKind) -> [u8; 3] {
        match kind {
            CodeTokenKind::Comment => self.syntax_comment,
            CodeTokenKind::StringLit => self.syntax_string,
            CodeTokenKind::Number => self.syntax_number,
            CodeTokenKind::Keyword => self.syntax_keyword,
            CodeTokenKind::TypeName => self.syntax_type,
            CodeTokenKind::Function => self.syntax_function,
        }
    }

    fn syntax_color(self, kind: CodeTokenKind) -> AdaptiveColor {
        rgb_to_adaptive(self.syntax_rgb(kind))
    }
}

fn is_hash_comment_lang(lang: &str) -> bool {
    matches!(
        lang,
        "py" | "python"
            | "sh"
            | "bash"
            | "zsh"
            | "shell"
            | "yaml"
            | "yml"
            | "toml"
            | "rb"
            | "ruby"
            | "r"
            | "perl"
            | "makefile"
            | "dockerfile"
            | "ps1"
            | "powershell"
            | "ini"
            | "conf"
    )
}

fn is_dash_comment_lang(lang: &str) -> bool {
    matches!(lang, "sql" | "lua" | "hs" | "haskell")
}

fn is_code_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "crate"
            | "def"
            | "default"
            | "del"
            | "do"
            | "dyn"
            | "elif"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "extern"
            | "false"
            | "finally"
            | "fn"
            | "for"
            | "from"
            | "func"
            | "function"
            | "go"
            | "if"
            | "impl"
            | "import"
            | "in"
            | "interface"
            | "is"
            | "lambda"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "new"
            | "nil"
            | "none"
            | "not"
            | "null"
            | "or"
            | "package"
            | "pass"
            | "private"
            | "protected"
            | "pub"
            | "public"
            | "raise"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "trait"
            | "true"
            | "try"
            | "type"
            | "typeof"
            | "unsafe"
            | "use"
            | "var"
            | "void"
            | "where"
            | "while"
            | "with"
            | "yield"
            | "SELECT"
            | "FROM"
            | "WHERE"
            | "INSERT"
            | "UPDATE"
            | "DELETE"
            | "JOIN"
            | "ORDER"
            | "GROUP"
            | "BY"
            | "AND"
            | "OR"
            | "NOT"
            | "NULL"
            | "TRUE"
            | "FALSE"
            | "None"
            | "True"
            | "False"
            | "Some"
            | "Ok"
            | "Err"
            | "Self"
    )
}

/// Lightweight lexical tokenizer used only when the Markdown paper polarity differs from the app's
/// global `color_scheme` (where NSH's built-in syntect palette would render inverted colors).
pub(crate) fn tokenize_code_for_highlight(
    source: &str,
    language: Option<&str>,
) -> Vec<(Range<usize>, CodeTokenKind)> {
    let lang = language
        .map(|l| l.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if lang.is_empty() || matches!(lang.as_str(), "text" | "txt" | "plain" | "plaintext") {
        return Vec::new();
    }
    let hash_comments = is_hash_comment_lang(&lang);
    let dash_comments = is_dash_comment_lang(&lang);
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // Line comment (`//`, `#`, or `--`).
        if (b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (hash_comments && b == b'#')
            || (dash_comments && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Comment));
            continue;
        }
        // Block comment (`/* ... */`).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push((start..i, CodeTokenKind::Comment));
            continue;
        }
        // Quoted string literal (`"..."`, `'...'`, `` `...` ``).
        if b == b'"' || b == b'\'' || b == b'`' {
            // Skip Rust lifetime tokens like `'a` or `'static`.
            if b == b'\''
                && i + 1 < len
                && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
                && (i + 2 >= len || bytes[i + 2] != b'\'')
            {
                i += 1;
                continue;
            }
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if quote != b'`' && bytes[i] == b'\n' {
                    break;
                }
                i += 1;
            }
            out.push((start..i, CodeTokenKind::StringLit));
            continue;
        }
        // Numeric literal.
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            out.push((start..i, CodeTokenKind::Number));
            continue;
        }
        // Identifier / keyword / type / function call.
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &source[start..i];
            if is_code_keyword(word) {
                out.push((start..i, CodeTokenKind::Keyword));
            } else if i < len && bytes[i] == b'(' {
                out.push((start..i, CodeTokenKind::Function));
            } else if b.is_ascii_uppercase() && word.bytes().any(|c| c.is_ascii_lowercase()) {
                out.push((start..i, CodeTokenKind::TypeName));
            }
            continue;
        }
        // Advance to next UTF-8 char boundary.
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn cross_polarity_code_highlighter(
    surface_palette: Memo<MarkdownSurfacePalette>,
) -> CodeHighlighter {
    CodeHighlighter::new(move |code| {
        tokenize_code_for_highlight(code.code.as_str(), code.language.as_deref())
            .into_iter()
            .map(|(range, kind)| {
                let style = StyleRefinement::default()
                    .text_color(move || surface_palette.get().syntax_color(kind));
                (range, style)
            })
            .collect()
    })
}

/// Embedded SVG icons used by interactive Markdown code block and table cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdCardIcon {
    Search,
    CodeWrap,
    CodeUnwrap,
    CodeCopy,
    CodeCheck,
    TableCard,
}

impl MdCardIcon {
    /// Returns a cached base64 `data:image/svg+xml` URI for this icon.
    fn uri(self) -> String {
        use base64::Engine as _;
        const SEARCH_SVG: &[u8] = include_bytes!("../assets/icons/search.svg");
        const CODE_WRAP_SVG: &[u8] = include_bytes!("../assets/icons/code-wrap.svg");
        const CODE_UNWRAP_SVG: &[u8] = include_bytes!("../assets/icons/code-unwrap.svg");
        const CODE_COPY_SVG: &[u8] = include_bytes!("../assets/icons/code-copy.svg");
        const CODE_CHECK_SVG: &[u8] = include_bytes!("../assets/icons/code-check.svg");
        const TABLE_CARD_SVG: &[u8] = include_bytes!("../assets/icons/table-card.svg");
        static CACHE: [OnceLock<String>; 6] = [
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
        ];
        let (slot, bytes): (usize, &[u8]) = match self {
            Self::Search => (0, SEARCH_SVG),
            Self::CodeWrap => (1, CODE_WRAP_SVG),
            Self::CodeUnwrap => (2, CODE_UNWRAP_SVG),
            Self::CodeCopy => (3, CODE_COPY_SVG),
            Self::CodeCheck => (4, CODE_CHECK_SVG),
            Self::TableCard => (5, TABLE_CARD_SVG),
        };
        CACHE[slot]
            .get_or_init(|| {
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                )
            })
            .clone()
    }
}

fn md_card_icon(
    icon: MdCardIcon,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(icon.uri())
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .object_fit(ResizeMode::Contain)
        .tint_color(tint)
        .accessibility_elements_hidden(true)
}

fn md_card_icon_reactive(
    icon: impl Fn() -> MdCardIcon + 'static,
    size: f32,
    tint: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(move || icon().uri())
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .object_fit(ResizeMode::Contain)
        .tint_color(tint)
        .accessibility_elements_hidden(true)
}

/// Parses a user-entered Markdown display width value (`""` or `"auto"` -> `Some(None)`,
/// `"80"` / `"80%"` -> `Some(Some(80.0))` clamped to `[30, 100]`, invalid text -> `None`).
pub(crate) fn parse_width_percent_input(raw: &str) -> Option<Option<f32>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Some(None);
    }
    let numeric = trimmed.strip_suffix('%').unwrap_or(trimmed).trim();
    let parsed: f32 = numeric.parse().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(clamp_markdown_width_percent(Some(parsed)))
}

/// Floating display-width (`%`) control card anchored near the top of the Markdown viewport.
///
/// Offers a live Auto / `%` badge, `-5%` / `+5%` stepper buttons, a directly editable numeric
/// percentage input, a smooth `30..=100%` slider, and quick preset chips (`Auto`, `60%`, `75%`,
/// `85%`, `100%`). Dismisses on Escape or clicking outside.
pub(crate) fn display_width_popover(state: MarkdownState, reading: Reading) -> impl IntoElement {
    let initial_input = untracked(|| reading.markdown_width_percent())
        .map(|pct| format!("{}", pct.round() as u32))
        .unwrap_or_default();
    let typed = signal(initial_input);

    // Keep the editable numeric field synced whenever stepper buttons, slider, or presets update
    // the persisted width setting.
    effect(move || {
        let expected = reading
            .markdown_width_percent()
            .map(|pct| format!("{}", pct.round() as u32))
            .unwrap_or_default();
        if untracked(|| typed.get()) != expected {
            typed.set(expected);
        }
    });

    let apply_percent = move |next: Option<f32>| {
        state.full_width.set(false);
        reading.set_markdown_width_percent(next);
    };

    let commit_typed = move || {
        let raw = untracked(|| typed.get());
        match parse_width_percent_input(&raw) {
            Some(parsed) => {
                apply_percent(parsed);
                let normalized = parsed
                    .map(|pct| format!("{}", pct.round() as u32))
                    .unwrap_or_default();
                typed.set(normalized);
            }
            None => {
                let fallback = untracked(|| reading.markdown_width_percent())
                    .map(|pct| format!("{}", pct.round() as u32))
                    .unwrap_or_default();
                typed.set(fallback);
            }
        }
    };

    let stepper_btn = move |glyph: &'static str, a11y_key: &'static str, delta: f32| {
        button()
            .accessibility_label(move || Some(SharedString::from(t!(a11y_key))))
            .on_press(move || {
                state.full_width.set(false);
                let _ = reading.step_markdown_width_percent(delta);
            })
            .cursor(Cursor::Pointer)
            .w(px(28.0))
            .h(px(28.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .hover(|s| s.bg(move || theme().accent))
            .focus_visible(|s| s.border_color(move || theme().ring))
            .child(
                text(glyph)
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().popover_foreground),
            )
    };

    let preset_chip = move |target: Option<f32>| {
        let is_active = move || match (reading.markdown_width_percent(), target) {
            (None, None) => true,
            (Some(cur), Some(want)) => (cur - want).abs() < 0.5,
            _ => false,
        };
        let label = move || match target {
            Some(pct) => format!("{}%", pct.round() as u32),
            None => t!("markdown.width.auto"),
        };
        button()
            .accessibility_label(move || Some(SharedString::from(label())))
            .on_press(move || apply_percent(target))
            .cursor(Cursor::Pointer)
            .flex_1()
            .h(px(26.0))
            .px(px(6.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(move || {
                if is_active() {
                    theme().primary
                } else {
                    theme().border
                }
            })
            .bg(move || {
                if is_active() {
                    theme().primary
                } else {
                    theme().secondary
                }
            })
            .hover(move |s| {
                s.bg(move || {
                    if is_active() {
                        theme().primary
                    } else {
                        theme().accent
                    }
                })
            })
            .focus_visible(|s| s.border_color(move || theme().ring))
            .child(
                text(label)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .tabular_nums()
                    .text_color(move || {
                        if is_active() {
                            theme().primary_foreground
                        } else {
                            theme().foreground
                        }
                    }),
            )
    };

    let card_view = view()
        .w(px(304.0))
        .p(px(12.0))
        .gap(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .shadow_lg()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    text(move || t!("markdown.width.title"))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(99.0))
                        .bg(move || theme().accent)
                        .child(
                            text(move || match reading.markdown_width_percent() {
                                Some(pct) => format!("{}%", pct.round() as u32),
                                None => format!("{} (860 px)", t!("markdown.width.auto")),
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .tabular_nums()
                            .text_color(move || theme().accent_foreground),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(stepper_btn("-", "markdown.width.decrease", -5.0))
                .child(
                    view()
                        .flex_1()
                        .h(px(28.0))
                        .px(px(8.0))
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .child(
                            input()
                                .value(move || typed.get())
                                .placeholder(t!("markdown.width.auto"))
                                .label(t!("markdown.width.title"))
                                .on_change(move |v: &str| typed.set(v.to_owned()))
                                .on_submit(move |_: &str| commit_typed())
                                .on_blur(commit_typed)
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(12.5))
                                .text_color(move || theme().foreground)
                                .placeholder_color(move || color(theme().muted_foreground))
                                .caret_color(move || color(theme().foreground)),
                        )
                        .child(
                            text("%")
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(stepper_btn("+", "markdown.width.increase", 5.0)),
        )
        .child(
            view()
                .flex_col()
                .gap(px(4.0))
                .child(
                    slider()
                        .value(move || {
                            Some(SliderValue::Single(f64::from(
                                reading.markdown_width_percent().unwrap_or(75.0),
                            )))
                        })
                        .min(f64::from(MIN_MARKDOWN_WIDTH_PERCENT))
                        .max(f64::from(MAX_MARKDOWN_WIDTH_PERCENT))
                        .step(1.0)
                        .accessibility_label(t!("markdown.width.title"))
                        .on_change(move |value: &SliderValue| {
                            apply_percent(Some(value.start() as f32));
                        })
                        .w_full()
                        .h(px(20.0))
                        .justify_center()
                        .track_class(SLIDER_TRACK)
                        .range_class(SLIDER_RANGE)
                        .thumb_class(SLIDER_THUMB),
                )
                .child(
                    text(move || t!("markdown.width.percent_hint"))
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(preset_chip(None))
                .child(preset_chip(Some(60.0)))
                .child(preset_chip(Some(75.0)))
                .child(preset_chip(Some(85.0)))
                .child(preset_chip(Some(100.0))),
        );

    dismissible_dialog(
        t!("markdown.width.title"),
        DialogPlacement::TopLeft {
            top: px(78.0),
            left: px(220.0),
        },
        move || state.close_width_popover(),
        card_view,
    )
}

/// One logical line of a Markdown code block paired with line-relative syntax token spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HighlightedLine<'a> {
    /// 1-based line number displayed in the left gutter.
    pub(crate) number: usize,
    /// Line text with trailing `\r` / `\n` removed.
    pub(crate) text: &'a str,
    /// Ascending, non-overlapping byte ranges relative to `text`.
    pub(crate) spans: Vec<(Range<usize>, PygmentsToken)>,
}

/// Splits `source` and document-relative `spans` into logical lines with line-relative token
/// ranges, slicing multi-line tokens cleanly across line breaks and normalizing CRLF endings.
#[must_use]
pub(crate) fn split_highlighted_lines<'a>(
    source: &'a str,
    spans: &[(Range<usize>, PygmentsToken)],
) -> Vec<HighlightedLine<'a>> {
    let clean = source.strip_suffix('\n').unwrap_or(source);
    let clean = clean.strip_suffix('\r').unwrap_or(clean);
    if clean.is_empty() {
        return vec![HighlightedLine {
            number: 1,
            text: "",
            spans: Vec::new(),
        }];
    }

    let mut out = Vec::new();
    let mut line_start = 0usize;
    let mut span_idx = 0usize;
    let mut line_num = 1usize;

    let mut push_line = |start: usize, end: usize, number: usize| {
        let text = clean.get(start..end).unwrap_or("");
        while span_idx < spans.len() && spans[span_idx].0.end <= start {
            span_idx += 1;
        }
        let mut line_spans = Vec::new();
        let mut i = span_idx;
        while i < spans.len() && spans[i].0.start < end {
            let (ref range, tok) = spans[i];
            let rel_start = range.start.max(start) - start;
            let rel_end = range.end.min(end) - start;
            if rel_start < rel_end
                && text.is_char_boundary(rel_start)
                && text.is_char_boundary(rel_end)
            {
                line_spans.push((rel_start..rel_end, tok));
            }
            if range.end <= end {
                span_idx = i + 1;
            }
            i += 1;
        }
        out.push(HighlightedLine {
            number,
            text,
            spans: line_spans,
        });
    };

    for (idx, b) in clean.bytes().enumerate() {
        if b == b'\n' {
            let end = if idx > line_start && clean.as_bytes()[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            push_line(line_start, end, line_num);
            line_num += 1;
            line_start = idx + 1;
        }
    }
    push_line(line_start, clean.len(), line_num);
    out
}

/// Builds a syntax-colored NSH [`Text`] element for a single logical code line.
fn build_highlighted_line_text(
    line_text: &str,
    line_spans: &[(Range<usize>, PygmentsToken)],
    style_choice: PygmentsStyle,
    paper_is_dark: bool,
    paper_rgb: (u8, u8, u8),
    ink_rgb: (u8, u8, u8),
) -> Text {
    if line_text.is_empty() {
        return text(" ");
    }
    if line_spans.is_empty() {
        return text(line_text.to_owned());
    }
    let mut children: Vec<AnyElement> = Vec::with_capacity(line_spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for (range, tok) in line_spans {
        if range.start > cursor
            && let Some(plain) = line_text.get(cursor..range.start)
        {
            children.push(text(plain.to_owned()).into_element());
        }
        if let Some(slice) = line_text.get(range.clone()) {
            let (r, g, b) = style_choice.token_rgb(*tok, paper_is_dark, paper_rgb, ink_rgb);
            let mut span = text(slice.to_owned()).text_color(rgb_to_adaptive([r, g, b]));
            if tok.is_italic() {
                span = span.italic();
            }
            if tok.is_bold() {
                span = span.font_weight(FontWeight::SEMIBOLD);
            }
            children.push(span.into_element());
        }
        cursor = range.end;
    }
    if cursor < line_text.len()
        && let Some(tail) = line_text.get(cursor..)
    {
        children.push(text(tail.to_owned()).into_element());
    }
    text("").children(children)
}

/// Shared reactive reader context passed into [`render_markdown_code_block`].
#[derive(Clone, Copy)]
struct CodeCardContext<FS, FF> {
    surface_palette: Memo<MarkdownSurfacePalette>,
    available_langs: Signal<Arc<Vec<CodeLanguage>>>,
    custom_pygments_path: Memo<Option<String>>,
    code_style: Memo<PygmentsStyle>,
    mono_font_size: FS,
    mono_font_family: FF,
}

/// Resolves the active application UI font family (`theme().font_sans` when customized in
/// Settings, or `"system-ui"` to match the platform UI font) so interactive chrome mounted
/// inside a Markdown `TextView` uses the app UI font rather than the document's reading font.
#[must_use]
fn app_ui_font_family() -> SharedString {
    theme()
        .font_sans
        .clone()
        .unwrap_or_else(|| SharedString::from("system-ui"))
}

/// Renders an interactive Markdown code block card with a header bar (`Code block`, optional
/// `Pygments` badge, searchable language dropdown, `Wrap lines`/`Unwrap lines`, and `Copy`),
/// line-numbered gutter, and hybrid Pygments + pure-Rust syntax highlighting.
fn render_markdown_code_block<FS, FF>(
    code: &CodeBlock,
    ctx: CodeCardContext<FS, FF>,
) -> impl IntoElement + use<FS, FF>
where
    FS: Fn() -> Points + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
{
    let CodeCardContext {
        surface_palette,
        available_langs,
        custom_pygments_path,
        code_style,
        mono_font_size,
        mono_font_family,
    } = ctx;
    let source: Arc<str> = Arc::from(code.code.as_str());
    let active_lang: Signal<Option<String>> = signal(code.language.clone());
    let wrapped = signal(true);
    let copied = signal(false);
    let copy_timer: Stored<Option<Spawned<()>>> = stored(None);
    let lang_open = signal(false);
    let lang_query = signal(String::new());
    let card_owner = Owner::current();

    let initial = highlight_sync_fast(&source, code.language.as_deref());
    let spans: Signal<Arc<crate::markdown_code::HighlightSpans>> = signal(Arc::new(initial.spans));
    let via_pygments = signal(initial.via_pygments);
    let hl_gen = stored(0u64);
    let hl_task: Stored<Option<Spawned<()>>> = stored(None);

    let src_for_hl = Arc::clone(&source);
    effect(move || {
        let lang_opt = active_lang.get();
        let custom_path = custom_pygments_path.get();
        let fast = highlight_sync_fast(&src_for_hl, lang_opt.as_deref());
        let already_pygments = fast.via_pygments;
        batch(|| {
            spans.set(Arc::new(fast.spans));
            via_pygments.set(already_pygments);
        });
        if let Some(prev) = hl_task.replace(None) {
            prev.cancel();
        }
        let seq = hl_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        let Some(lang_str) = lang_opt
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        if already_pygments || src_for_hl.is_empty() {
            return;
        }
        let src_bg = Arc::clone(&src_for_hl);
        let task = card_owner.run(|| {
            spawn(async move {
                let res = blocking(move || {
                    highlight_pygments_blocking(&src_bg, &lang_str, custom_path.as_deref())
                })
                .await;
                if hl_gen.try_with(|g| *g) != Some(seq) {
                    return;
                }
                let _ = hl_task.try_with(|slot| *slot = None);
                if let Ok(Some(pyg_spans)) = res {
                    batch(|| {
                        let _ = spans.try_set(Arc::new(pyg_spans));
                        let _ = via_pygments.try_set(true);
                    });
                }
            })
        });
        hl_task.replace(Some(task));
    });

    let border_col = move || surface_palette.get().border_color();
    let code_card_bg = move || surface_palette.get().surface_muted_color();
    let header_bg = move || {
        let p = surface_palette.get();
        rgb_to_adaptive(mix_rgb(
            p.surface_muted,
            p.ink,
            if p.is_dark { 0.04 } else { 0.025 },
        ))
    };
    let ink_fg = move || surface_palette.get().ink_color();
    let muted_fg = move || surface_palette.get().muted_ink_color();
    let hover_bg = move || surface_palette.get().code_pill_bg_color();
    let copied_fg = move || rgb_to_adaptive(surface_palette.get().alert_tip);

    let resolved_lang_label = move || {
        let raw = active_lang.get();
        if raw.as_deref().map(str::trim).is_none_or(str::is_empty) {
            return t!("markdown.code.plain_text");
        }
        let name = available_langs.with(|langs| resolve_display_name(langs, raw.as_deref()));
        if name == "Plain Text" {
            t!("markdown.code.plain_text")
        } else {
            name
        }
    };

    let filtered_langs = computed(move || {
        let q = lang_query.get();
        available_langs.with(|langs| {
            filter_languages(langs, &q)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    let lang_trigger = button()
        .accessibility_label(move || Some(SharedString::from(resolved_lang_label())))
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .font_family(app_ui_font_family)
        .text_left()
        .line_height(LineHeight::Multiple(1.35))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(resolved_lang_label)
                .max_w(px(170.0))
                .truncate()
                .font_family(app_ui_font_family)
                .text_left()
                .line_height(LineHeight::Multiple(1.35))
                .text_size(px(12.0))
                .text_color(muted_fg),
        )
        .child(view().flex_shrink_0().child(dropdown_arrow()));

    let lang_dropdown = popover()
        .open(move || Some(lang_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let PopoverEvent::OpenChange(next, _) = *ev {
                if next {
                    lang_query.set(String::new());
                }
                lang_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(lang_trigger)
        .child({
            let search_row = view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(md_card_icon(MdCardIcon::Search, 13.0, move || {
                    theme().muted_foreground
                }))
                .child(
                    input()
                        .value(move || lang_query.get())
                        .placeholder(t!("markdown.code.search_language"))
                        .label(t!("markdown.code.search_language"))
                        .auto_focus(true)
                        .on_change(move |q: &str| lang_query.set(q.to_owned()))
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(app_ui_font_family)
                        .text_left()
                        .line_height(LineHeight::Multiple(1.35))
                        .text_size(px(12.5))
                        .text_color(move || theme().foreground)
                        .placeholder_color(move || color(theme().muted_foreground))
                        .caret_color(move || color(theme().foreground)),
                );

            let lang_list = list(
                move || filtered_langs.with(Vec::len),
                move |pos| {
                    let lang_item = computed(move || {
                        filtered_langs.with(|items| items.get(pos.index()).cloned())
                    });
                    let is_selected = move || {
                        let raw = active_lang.get();
                        let resolved =
                            available_langs.with(|all| resolve_display_name(all, raw.as_deref()));
                        lang_item.with(|opt| opt.as_ref().is_some_and(|l| l.name == resolved))
                    };
                    button()
                        .accessibility_label(move || {
                            lang_item.with(|opt| {
                                opt.as_ref().map(|l| {
                                    let label = if l.alias.is_empty() {
                                        t!("markdown.code.plain_text")
                                    } else {
                                        l.name.clone()
                                    };
                                    SharedString::from(label)
                                })
                            })
                        })
                        .on_press(move || {
                            if let Some(lang) = untracked(|| lang_item.get()) {
                                let next = (!lang.alias.is_empty()).then_some(lang.alias);
                                active_lang.set(next);
                                lang_query.set(String::new());
                                lang_open.set(false);
                            }
                        })
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(px(28.0))
                        .px(px(8.0))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .rounded(px(5.0))
                        .bg(move || {
                            if is_selected() {
                                theme().accent
                            } else {
                                AdaptiveColor::TRANSPARENT
                            }
                        })
                        .hover(|s| s.bg(move || theme().accent))
                        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                        .child(
                            text(move || {
                                lang_item.with(|opt| match opt {
                                    Some(l) if l.alias.is_empty() => t!("markdown.code.plain_text"),
                                    Some(l) => l.name.clone(),
                                    None => String::new(),
                                })
                            })
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .font_family(app_ui_font_family)
                            .text_left()
                            .line_height(LineHeight::Multiple(1.35))
                            .text_size(px(12.5))
                            .text_color(move || {
                                if is_selected() {
                                    theme().accent_foreground
                                } else {
                                    theme().popover_foreground
                                }
                            }),
                        )
                        .child(when(is_selected, move || {
                            check_mark(13.0, move || theme().primary)
                        }))
                },
            )
            .estimated_item_size(px(28.0))
            .empty(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(10.0))
                    .items_center()
                    .child(
                        text(move || t!("markdown.code.no_languages"))
                            .font_family(app_ui_font_family)
                            .text_left()
                            .line_height(LineHeight::Multiple(1.35))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
            .fading_edge_length(Reactive::Static(nsh_core::FadingEdge::both(px(10.0))))
            .w_full()
            .h(move || {
                let n = filtered_langs.with(Vec::len);
                if n == 0 {
                    px(44.0)
                } else {
                    px((n as f32 * 28.0).clamp(28.0, 260.0))
                }
            });

            view()
                .w(px(230.0))
                .p(px(6.0))
                .gap(px(4.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .font_family(app_ui_font_family)
                .text_left()
                .line_height(LineHeight::Multiple(1.35))
                .shadow_lg()
                .child(search_row)
                .child(lang_list)
        });

    let divider = move || view().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(border_col);

    let wrap_btn = button()
        .accessibility_label(move || {
            Some(SharedString::from(if wrapped.get() {
                t!("markdown.code.unwrap_lines")
            } else {
                t!("markdown.code.wrap_lines")
            }))
        })
        .on_press(move || wrapped.update(|w| *w = !*w))
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(md_card_icon_reactive(
            move || {
                if wrapped.get() {
                    MdCardIcon::CodeUnwrap
                } else {
                    MdCardIcon::CodeWrap
                }
            },
            14.0,
            muted_fg,
        ))
        .child(
            text(move || {
                if wrapped.get() {
                    t!("markdown.code.unwrap_lines")
                } else {
                    t!("markdown.code.wrap_lines")
                }
            })
            .font_family(app_ui_font_family)
            .text_left()
            .line_height(LineHeight::Multiple(1.35))
            .text_size(px(12.0))
            .text_color(muted_fg),
        );

    let src_for_copy = Arc::clone(&source);
    let copy_btn = button()
        .accessibility_label(move || {
            Some(SharedString::from(if copied.get() {
                t!("markdown.code.copied")
            } else {
                t!("markdown.code.copy")
            }))
        })
        .on_press(move || {
            drop(set_clipboard_text(src_for_copy.as_ref()));
            copied.set(true);
            if let Some(prev) = copy_timer.replace(None) {
                prev.cancel();
            }
            let handle = card_owner.run(|| {
                set_timeout(Duration::from_millis(1800), move || {
                    let _ = copy_timer.try_with(|slot| *slot = None);
                    let _ = copied.try_set(false);
                })
            });
            copy_timer.replace(Some(handle));
        })
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(md_card_icon_reactive(
            move || {
                if copied.get() {
                    MdCardIcon::CodeCheck
                } else {
                    MdCardIcon::CodeCopy
                }
            },
            14.0,
            move || {
                if copied.get() {
                    copied_fg()
                } else {
                    muted_fg()
                }
            },
        ))
        .child(
            text(move || {
                if copied.get() {
                    t!("markdown.code.copied")
                } else {
                    t!("markdown.code.copy")
                }
            })
            .font_family(app_ui_font_family)
            .text_left()
            .line_height(LineHeight::Multiple(1.35))
            .text_size(px(12.0))
            .text_color(move || {
                if copied.get() {
                    copied_fg()
                } else {
                    muted_fg()
                }
            }),
        );

    let header = view()
        .w_full()
        .h(px(34.0))
        .px(px(12.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .bg(header_bg)
        .border_b_1()
        .border_color(border_col)
        .font_family(app_ui_font_family)
        .text_left()
        .line_height(LineHeight::Multiple(1.35))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    text(move || t!("markdown.code.title"))
                        .font_family(app_ui_font_family)
                        .text_left()
                        .line_height(LineHeight::Multiple(1.35))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg),
                )
                .child(when(
                    move || via_pygments.get(),
                    move || {
                        view()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(99.0))
                            .bg(hover_bg)
                            .child(
                                text(move || t!("markdown.code.pygments_active"))
                                    .font_family(app_ui_font_family)
                                    .text_left()
                                    .line_height(LineHeight::Multiple(1.35))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(muted_fg),
                            )
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(lang_dropdown)
                .child(divider())
                .child(wrap_btn)
                .child(divider())
                .child(copy_btn),
        );

    let src_for_body = Arc::clone(&source);
    let body = dynamic(move || {
        let current_spans = spans.get();
        let is_wrapped = wrapped.get();
        let style_choice = code_style.get();
        let pal = surface_palette.get();
        let paper_rgb = (
            pal.surface_muted[0],
            pal.surface_muted[1],
            pal.surface_muted[2],
        );
        let ink_rgb = (pal.ink[0], pal.ink[1], pal.ink[2]);
        let lines = split_highlighted_lines(&src_for_body, &current_spans);
        let line_count = lines.len();
        let gutter_w = if line_count >= 1000 {
            44.0
        } else if line_count >= 100 {
            36.0
        } else {
            28.0
        };

        let mut rows = view()
            .flex_col()
            .direction(LayoutDirection::Ltr)
            .text_left()
            .py(px(10.0))
            .pr(px(14.0))
            .pl(px(8.0));
        if is_wrapped {
            rows = rows.w_full();
        }

        for line in lines {
            let gutter = text(line.number.to_string())
                .w(px(gutter_w))
                .flex_shrink_0()
                .pr(px(10.0))
                .text_right()
                .tabular_nums()
                .text_size(mono_font_size)
                .line_height(LineHeight::Multiple(1.6))
                .font_family(mono_font_family)
                .text_color(move || surface_palette.get().muted_ink_color().opacity(0.65));

            let line_text = build_highlighted_line_text(
                line.text,
                &line.spans,
                style_choice,
                pal.is_dark,
                paper_rgb,
                ink_rgb,
            )
            .select_text()
            .writing_direction(WritingDirection::Ltr)
            .text_left()
            .text_size(mono_font_size)
            .line_height(LineHeight::Multiple(1.6))
            .font_family(mono_font_family)
            .text_color(ink_fg);

            let line_text = if is_wrapped {
                line_text.flex_1().min_w(px(0.0))
            } else {
                line_text.number_of_lines(1u32)
            };

            let mut row = view()
                .flex_row()
                .items_start()
                .child(gutter)
                .child(line_text);
            if is_wrapped {
                row = row.w_full();
            }
            rows = rows.child(row);
        }

        if is_wrapped {
            rows.into_element()
        } else {
            scroll()
                .horizontal()
                .fading_edge_length(Reactive::Static(nsh_core::FadingEdge::both(px(12.0))))
                .w_full()
                .child(rows)
                .into_element()
        }
    });

    view()
        .flex_col()
        .w_full()
        .my(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border_col)
        .bg(code_card_bg)
        .overflow_hidden()
        .child(header)
        .child(body)
}

/// Custom node name emitted by [`EcclesiaTablePlugin`] for GFM Markdown tables.
const ECCLESIA_TABLE_NODE: &str = "ecclesia_table";
/// Custom node attribute storing compact JSON metadata (`headers`, `rows`, `align`).
const ECCLESIA_TABLE_JSON_ATTR: &str = "table_json";

/// Extracted plain-text structure of a Markdown table for Markdown / CSV / TSV copying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtractedTableData {
    /// Header cell plain text.
    pub(crate) headers: Vec<String>,
    /// Body rows of plain cell text.
    pub(crate) rows: Vec<Vec<String>>,
    /// Column alignments (`Left`, `Center`, `Right`, or `None`).
    pub(crate) aligns: Vec<Option<TableAlign>>,
}

impl ExtractedTableData {
    /// Serializes this extracted table structure into a compact JSON string.
    fn to_json_string(&self) -> String {
        let align_strs: Vec<Option<&'static str>> = self
            .aligns
            .iter()
            .map(|a| match a {
                Some(TableAlign::Left) => Some("left"),
                Some(TableAlign::Center) => Some("center"),
                Some(TableAlign::Right) => Some("right"),
                None => None,
            })
            .collect();
        serde_json::json!({
            "headers": self.headers,
            "rows": self.rows,
            "align": align_strs,
        })
        .to_string()
    }

    /// Parses compact JSON metadata produced by [`Self::to_json_string`].
    pub(crate) fn from_json_str(raw: &str) -> Option<Self> {
        let val: serde_json::Value = serde_json::from_str(raw).ok()?;
        let headers: Vec<String> = val
            .get("headers")?
            .as_array()?
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_owned())
            .collect();
        let rows: Vec<Vec<String>> = val
            .get("rows")?
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .map(|cells| {
                        cells
                            .iter()
                            .map(|c| c.as_str().unwrap_or_default().to_owned())
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();
        let aligns: Vec<Option<TableAlign>> = val
            .get("align")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|a| match a.as_str() {
                        Some("left") => Some(TableAlign::Left),
                        Some("center") => Some(TableAlign::Center),
                        Some("right") => Some(TableAlign::Right),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            headers,
            rows,
            aligns,
        })
    }
}

/// Extracts plain text iteratively from `mdast` inline/block children.
fn mdast_plain_text(nodes: &[mdast::Node]) -> String {
    let mut out = String::new();
    let mut stack = vec![nodes.iter()];
    while let Some(top) = stack.last_mut() {
        let Some(node) = top.next() else {
            stack.pop();
            continue;
        };
        match node {
            mdast::Node::Text(x) => out.push_str(&x.value),
            mdast::Node::InlineCode(x) => out.push_str(&x.value),
            mdast::Node::InlineMath(x) => out.push_str(&x.value),
            mdast::Node::Code(x) => out.push_str(&x.value),
            mdast::Node::Math(x) => out.push_str(&x.value),
            mdast::Node::Html(x) => out.push_str(&x.value),
            mdast::Node::Image(img) => out.push_str(&img.alt),
            mdast::Node::Break(_) => out.push('\n'),
            _ => {
                if let Some(children) = node.children() {
                    stack.push(children.iter());
                }
            }
        }
    }
    out.trim().to_owned()
}

/// Extracts header cells, body rows, and column alignments from an `mdast::Table`.
fn extract_table_data(tbl: &mdast::Table) -> ExtractedTableData {
    let aligns: Vec<Option<TableAlign>> = tbl
        .align
        .iter()
        .map(|a| match a {
            mdast::AlignKind::Left => Some(TableAlign::Left),
            mdast::AlignKind::Center => Some(TableAlign::Center),
            mdast::AlignKind::Right => Some(TableAlign::Right),
            mdast::AlignKind::None => None,
        })
        .collect();
    let mut row_iter = tbl.children.iter().filter_map(|child| match child {
        mdast::Node::TableRow(row) => Some(row),
        _ => None,
    });
    let read_row = |row: &mdast::TableRow| -> Vec<String> {
        row.children
            .iter()
            .map(|cell| mdast_plain_text(cell.children().map_or(&[][..], Vec::as_slice)))
            .collect()
    };
    let headers = row_iter.next().map(read_row).unwrap_or_default();
    let rows: Vec<Vec<String>> = row_iter.map(read_row).collect();
    ExtractedTableData {
        headers,
        rows,
        aligns,
    }
}

/// Markdown plugin converting every GFM `mdast::Node::Table` into an interactive custom card node
/// carrying both raw Markdown source and extracted JSON cell metadata.
pub(crate) struct EcclesiaTablePlugin;

impl MarkdownPlugin for EcclesiaTablePlugin {
    fn name(&self) -> &str {
        ECCLESIA_TABLE_NODE
    }

    fn block(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Block> {
        let mdast::Node::Table(tbl) = node else {
            return None;
        };
        let raw_md = cx.node_source(node)?.to_owned();
        let extracted = extract_table_data(tbl);
        let custom = CustomNode::new(ECCLESIA_TABLE_NODE)
            .with_text(raw_md)
            .with_attribute(ECCLESIA_TABLE_JSON_ATTR, extracted.to_json_string());
        Some(Block::Custom(custom))
    }
}

/// Custom node name emitted by [`EcclesiaScaledCodePlugin`] for inline monospace (`code` / `kbd`)
/// inside non-body typographic contexts (headings, `<small>`, `<sup>`, `<sub>`) so inline code
/// scales proportionally to the surrounding font size.
const ECCLESIA_SCALED_CODE_NODE: &str = "ecclesia_scaled_code";
/// Attribute identifying the surrounding typographic context (`h1`, `h2`, `h3`, `small`, etc.).
const ECCLESIA_SCALED_CODE_CTX_ATTR: &str = "ctx";
/// Attribute recording whether the span came from inline `code` or `<kbd>`.
const ECCLESIA_SCALED_CODE_KIND_ATTR: &str = "kind";

/// Typographic context around an inline monospace span used to scale its font size proportionally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScaledCodeContext {
    Body,
    H1,
    H2,
    H3,
    Small,
    SubSup,
    H1SubSup,
    H2SubSup,
    H3SubSup,
    SmallSubSup,
}

impl ScaledCodeContext {
    const fn as_attr(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::H1 => "h1",
            Self::H2 => "h2",
            Self::H3 => "h3",
            Self::Small => "small",
            Self::SubSup => "sub_sup",
            Self::H1SubSup => "h1_sub_sup",
            Self::H2SubSup => "h2_sub_sup",
            Self::H3SubSup => "h3_sub_sup",
            Self::SmallSubSup => "small_sub_sup",
        }
    }

    fn from_attr(raw: &str) -> Self {
        match raw {
            "h1" => Self::H1,
            "h2" => Self::H2,
            "h3" => Self::H3,
            "small" => Self::Small,
            "sub_sup" => Self::SubSup,
            "h1_sub_sup" => Self::H1SubSup,
            "h2_sub_sup" => Self::H2SubSup,
            "h3_sub_sup" => Self::H3SubSup,
            "small_sub_sup" => Self::SmallSubSup,
            _ => Self::Body,
        }
    }

    const fn with_small(self) -> Self {
        match self {
            Self::Body | Self::Small => Self::Small,
            Self::SubSup | Self::SmallSubSup => Self::SmallSubSup,
            other => other,
        }
    }

    const fn with_sub_sup(self) -> Self {
        match self {
            Self::Body | Self::SubSup => Self::SubSup,
            Self::H1 | Self::H1SubSup => Self::H1SubSup,
            Self::H2 | Self::H2SubSup => Self::H2SubSup,
            Self::H3 | Self::H3SubSup => Self::H3SubSup,
            Self::Small | Self::SmallSubSup => Self::SmallSubSup,
        }
    }

    fn context_font_px(self, body_px: f32) -> f32 {
        match self {
            Self::Body => body_px,
            Self::H1 => heading_font_px(body_px, 1),
            Self::H2 => heading_font_px(body_px, 2),
            Self::H3 => heading_font_px(body_px, 3),
            Self::Small => small_text_font_px(body_px),
            Self::SubSup => (body_px * 0.75).max(8.0),
            Self::H1SubSup => (heading_font_px(body_px, 1) * 0.75).max(9.0),
            Self::H2SubSup => (heading_font_px(body_px, 2) * 0.75).max(9.0),
            Self::H3SubSup => (heading_font_px(body_px, 3) * 0.75).max(8.5),
            Self::SmallSubSup => (small_text_font_px(body_px) * 0.75).max(7.5),
        }
    }
}

/// Computes the rendered heading pixel size for Markdown heading `level` (`1..=6`).
#[must_use]
fn heading_font_px(body_px: f32, level: u8) -> f32 {
    match level {
        1 => (body_px * 1.80).max(14.0),
        2 => (body_px * 1.33).max(12.0),
        3 => (body_px * 1.13).max(11.0),
        _ => body_px,
    }
}

/// Computes the rendered Markdown table body cell pixel size.
#[must_use]
fn table_body_font_px(body_px: f32) -> f32 {
    (body_px * (14.0 / 15.0)).max(9.0)
}

/// Computes the rendered Markdown table header cell pixel size.
#[must_use]
fn table_header_font_px(body_px: f32) -> f32 {
    (body_px * (13.5 / 15.0)).max(9.0)
}

/// Computes the rendered `<small>` and footnote pixel size.
#[must_use]
fn small_text_font_px(body_px: f32) -> f32 {
    (body_px * (13.0 / 15.0)).max(9.0)
}

/// Scales an inline monospace (`code` / `kbd`) font size in proportion to the surrounding
/// context's font size (`context_px`), preserving the user's ratio between monospace font size
/// (`mono_px`) and normal body font size (`body_px`).
#[must_use]
pub(crate) fn scaled_mono_font_px(context_px: f32, body_px: f32, mono_px: f32) -> f32 {
    if !context_px.is_finite() || context_px <= 0.0 {
        return if mono_px.is_finite() {
            mono_px.max(6.0)
        } else {
            12.0
        };
    }
    let ratio = if body_px.is_finite() && body_px > 0.0 && mono_px.is_finite() && mono_px > 0.0 {
        (mono_px / body_px).clamp(0.4, 2.5)
    } else {
        ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE
    };
    (context_px * ratio).max(6.0)
}

/// Generates a GitHub-style heading anchor slug matching NSH's built-in heading anchor rules.
fn heading_anchor_slug(nodes: &[mdast::Node]) -> Option<String> {
    let slug: String = mdast_plain_text(nodes)
        .trim()
        .chars()
        .filter_map(|c| {
            if c == ' ' {
                Some('-')
            } else if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c)
            } else {
                None
            }
        })
        .flat_map(char::to_lowercase)
        .collect();
    (!slug.is_empty()).then_some(slug)
}

/// Fast zero-allocation check for inline code or raw HTML tags (`<code>`, `<kbd>`, `<small>`,
/// `<sup>`, `<sub>`) inside an `mdast` subtree.
fn mdast_contains_inline_code_or_html(nodes: &[mdast::Node]) -> bool {
    for node in nodes {
        match node {
            mdast::Node::InlineCode(_) | mdast::Node::Html(_) => return true,
            _ => {
                if let Some(children) = node.children()
                    && mdast_contains_inline_code_or_html(children)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Fast zero-allocation check for `<small>`, `<sup>`, or `<sub>` HTML tags inside an `mdast`
/// subtree so plain body paragraphs bypass inline rewriting completely.
fn mdast_contains_scaled_html(nodes: &[mdast::Node]) -> bool {
    for node in nodes {
        match node {
            mdast::Node::Html(html) => {
                let lower = html.value.to_ascii_lowercase();
                if lower.contains("<small") || lower.contains("<sup") || lower.contains("<sub") {
                    return true;
                }
            }
            _ => {
                if let Some(children) = node.children()
                    && mdast_contains_scaled_html(children)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Recursively rewrites `Inline::Code` and `Inline::Keyboard` nodes inside non-body typographic
/// contexts into [`ECCLESIA_SCALED_CODE_NODE`] custom nodes. Returns `true` if any span changed.
fn rewrite_inlines_for_scaled_code(inlines: &mut [Inline], ctx: ScaledCodeContext) -> bool {
    let mut changed = false;
    for inline in inlines.iter_mut() {
        match inline {
            Inline::Code { code } if ctx != ScaledCodeContext::Body => {
                let raw = std::mem::take(code);
                *inline = Inline::Custom(
                    CustomNode::new(ECCLESIA_SCALED_CODE_NODE)
                        .with_text(raw)
                        .with_attribute(ECCLESIA_SCALED_CODE_CTX_ATTR, ctx.as_attr())
                        .with_attribute(ECCLESIA_SCALED_CODE_KIND_ATTR, "code"),
                );
                changed = true;
            }
            Inline::Keyboard { text } if ctx != ScaledCodeContext::Body => {
                let raw = std::mem::take(text);
                *inline = Inline::Custom(
                    CustomNode::new(ECCLESIA_SCALED_CODE_NODE)
                        .with_text(raw)
                        .with_attribute(ECCLESIA_SCALED_CODE_CTX_ATTR, ctx.as_attr())
                        .with_attribute(ECCLESIA_SCALED_CODE_KIND_ATTR, "kbd"),
                );
                changed = true;
            }
            Inline::Small { content } => {
                if rewrite_inlines_for_scaled_code(content, ctx.with_small()) {
                    changed = true;
                }
            }
            Inline::Superscript { content } | Inline::Subscript { content } => {
                if rewrite_inlines_for_scaled_code(content, ctx.with_sub_sup()) {
                    changed = true;
                }
            }
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::SearchMatch { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Link { content, .. } => {
                if rewrite_inlines_for_scaled_code(content, ctx) {
                    changed = true;
                }
            }
            _ => {}
        }
    }
    changed
}

/// Markdown plugin rewriting inline monospace spans inside headings (`H1`..`H3`) and scaled inline
/// wrappers (`<small>`, `<sup>`, `<sub>`) into custom nodes that scale proportionally to their
/// enclosing font size.
pub(crate) struct EcclesiaScaledCodePlugin;

impl MarkdownPlugin for EcclesiaScaledCodePlugin {
    fn name(&self) -> &str {
        ECCLESIA_SCALED_CODE_NODE
    }

    fn block(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Block> {
        match node {
            mdast::Node::Heading(heading) => {
                let base_ctx = match heading.depth {
                    1 => ScaledCodeContext::H1,
                    2 => ScaledCodeContext::H2,
                    3 => ScaledCodeContext::H3,
                    _ => ScaledCodeContext::Body,
                };
                if base_ctx == ScaledCodeContext::Body {
                    if !mdast_contains_scaled_html(&heading.children) {
                        return None;
                    }
                } else if !mdast_contains_inline_code_or_html(&heading.children) {
                    return None;
                }
                let mut content = cx.inlines(&heading.children);
                if !rewrite_inlines_for_scaled_code(&mut content, base_ctx) {
                    return None;
                }
                Some(Block::Heading {
                    level: heading.depth,
                    content,
                    anchor: heading_anchor_slug(&heading.children),
                    align: ColumnAlign::None,
                })
            }
            mdast::Node::Paragraph(para) => {
                if !mdast_contains_scaled_html(&para.children) {
                    return None;
                }
                let mut content = cx.inlines(&para.children);
                if !rewrite_inlines_for_scaled_code(&mut content, ScaledCodeContext::Body) {
                    return None;
                }
                Some(Block::Paragraph {
                    content,
                    align: ColumnAlign::None,
                })
            }
            _ => None,
        }
    }
}

/// Shared reactive typography and palette context passed to custom Markdown node renderers.
#[derive(Clone, Copy)]
struct CustomNodeContext<FB, FM, FMath, FF> {
    surface_palette: Memo<MarkdownSurfacePalette>,
    body_font_px: FB,
    mono_font_px: FM,
    math_font_px: FMath,
    mono_font_family: FF,
}

/// Dispatches custom Markdown blocks and inline nodes emitted by [`EcclesiaTablePlugin`] and
/// [`EcclesiaScaledCodePlugin`].
fn render_markdown_custom_node<FB, FM, FMath, FF>(
    node: &CustomNode,
    ctx: CustomNodeContext<FB, FM, FMath, FF>,
) -> AnyElement
where
    FB: Fn() -> f32 + Copy + 'static,
    FM: Fn() -> f32 + Copy + 'static,
    FMath: Fn() -> f32 + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
{
    if node.name == ECCLESIA_TABLE_NODE {
        render_markdown_table_card(node, ctx).into_element()
    } else if node.name == ECCLESIA_SCALED_CODE_NODE {
        render_markdown_scaled_code(node, ctx).into_element()
    } else {
        text(node.text.clone())
            .select_text()
            .text_color(move || ctx.surface_palette.get().ink_color())
            .into_element()
    }
}

/// Renders an inline monospace (`code` / `kbd`) span scaled proportionally to its enclosing
/// heading or inline wrapper while inheriting weight, italics, and link color naturally.
fn render_markdown_scaled_code<FB, FM, FMath, FF>(
    node: &CustomNode,
    ctx: CustomNodeContext<FB, FM, FMath, FF>,
) -> impl IntoElement + use<FB, FM, FMath, FF>
where
    FB: Fn() -> f32 + Copy + 'static,
    FM: Fn() -> f32 + Copy + 'static,
    FMath: Fn() -> f32 + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
{
    let scale_ctx = node
        .attributes
        .get(ECCLESIA_SCALED_CODE_CTX_ATTR)
        .map_or(ScaledCodeContext::Body, |raw| {
            ScaledCodeContext::from_attr(raw)
        });
    let scaled_px = move || {
        let body_px = (ctx.body_font_px)();
        let mono_px = (ctx.mono_font_px)();
        scaled_mono_font_px(scale_ctx.context_font_px(body_px), body_px, mono_px)
    };
    text(node.text.clone())
        .font_family(ctx.mono_font_family)
        .text_size(move || px(scaled_px()))
        .bg(move || ctx.surface_palette.get().code_pill_bg_color())
        .rounded(move || px((scaled_px() * 0.22).clamp(3.0, 6.0)))
}

/// Renders an interactive Markdown table card with a header bar matching code block cards
/// (`Table`, row x col dimension count, searchable `Markdown`/`CSV`/`TSV` copy format dropdown,
/// `Wrap lines`/`Unwrap lines` toggle, and `Copy`) over a native `TextView` table grid.
fn render_markdown_table_card<FB, FM, FMath, FF>(
    node: &CustomNode,
    ctx: CustomNodeContext<FB, FM, FMath, FF>,
) -> impl IntoElement + use<FB, FM, FMath, FF>
where
    FB: Fn() -> f32 + Copy + 'static,
    FM: Fn() -> f32 + Copy + 'static,
    FMath: Fn() -> f32 + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
{
    let surface_palette = ctx.surface_palette;
    let raw_md = SharedString::from(node.text.clone());
    let table_data = Arc::new(
        node.attributes
            .get(ECCLESIA_TABLE_JSON_ATTR)
            .and_then(|json| ExtractedTableData::from_json_str(json)),
    );
    let col_count = table_data.as_ref().as_ref().map_or(0, |d| {
        d.headers
            .len()
            .max(d.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(d.aligns.len())
    });
    let row_count = table_data.as_ref().as_ref().map_or(0, |d| d.rows.len());

    let copy_format = signal(TableCopyFormat::Markdown);
    let fmt_open = signal(false);
    let fmt_query = signal(String::new());
    let wrapped = signal(true);
    let copied = signal(false);
    let copy_timer: Stored<Option<Spawned<()>>> = stored(None);
    let card_owner = Owner::current();

    let paper_bg = move || surface_palette.get().paper_color();
    let border_col = move || surface_palette.get().border_color();
    let header_bg = move || {
        let p = surface_palette.get();
        rgb_to_adaptive(mix_rgb(
            p.surface_muted,
            p.ink,
            if p.is_dark { 0.04 } else { 0.025 },
        ))
    };
    let muted_fg = move || surface_palette.get().muted_ink_color();
    let hover_bg = move || surface_palette.get().code_pill_bg_color();
    let copied_fg = move || rgb_to_adaptive(surface_palette.get().alert_tip);

    let fmt_trigger = button()
        .accessibility_label(move || Some(SharedString::from(t!(copy_format.get().label_key()))))
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .font_family(app_ui_font_family)
        .text_left()
        .line_height(LineHeight::Multiple(1.35))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(
            text(move || t!(copy_format.get().label_key()))
                .font_family(app_ui_font_family)
                .text_left()
                .line_height(LineHeight::Multiple(1.35))
                .text_size(px(12.0))
                .text_color(muted_fg),
        )
        .child(view().flex_shrink_0().child(dropdown_arrow()));

    let fmt_dropdown = popover()
        .open(move || Some(fmt_open.get()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let PopoverEvent::OpenChange(next, _) = *ev {
                if next {
                    fmt_query.set(String::new());
                }
                fmt_open.set(next);
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(4.0))
        .margin(px(8.0))
        .trigger(fmt_trigger)
        .child({
            let search_row = view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(md_card_icon(MdCardIcon::Search, 13.0, move || {
                    theme().muted_foreground
                }))
                .child(
                    input()
                        .value(move || fmt_query.get())
                        .placeholder(t!("markdown.table.search_format"))
                        .label(t!("markdown.table.search_format"))
                        .auto_focus(true)
                        .on_change(move |q: &str| fmt_query.set(q.to_owned()))
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(app_ui_font_family)
                        .text_left()
                        .line_height(LineHeight::Multiple(1.35))
                        .text_size(px(12.5))
                        .text_color(move || theme().foreground)
                        .placeholder_color(move || color(theme().muted_foreground))
                        .caret_color(move || color(theme().foreground)),
                );

            let fmt_list = dynamic(move || {
                let q = fmt_query.get();
                let current = copy_format.get();
                let matches: Vec<TableCopyFormat> = TableCopyFormat::ALL
                    .into_iter()
                    .filter(|f| f.search_matches(&q))
                    .collect();
                if matches.is_empty() {
                    return view()
                        .px(px(8.0))
                        .py(px(8.0))
                        .items_center()
                        .child(
                            text("-")
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .into_element();
                }
                matches
                    .into_iter()
                    .fold(view().gap(px(2.0)), |col, fmt| {
                        let selected = current == fmt;
                        let label_key = fmt.label_key();
                        col.child(
                            button()
                                .accessibility_label(move || {
                                    Some(SharedString::from(t!(label_key)))
                                })
                                .on_press(move || {
                                    copy_format.set(fmt);
                                    fmt_query.set(String::new());
                                    fmt_open.set(false);
                                })
                                .cursor(Cursor::Pointer)
                                .w_full()
                                .h(px(28.0))
                                .px(px(8.0))
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .rounded(px(5.0))
                                .bg(move || {
                                    if selected {
                                        theme().accent
                                    } else {
                                        AdaptiveColor::TRANSPARENT
                                    }
                                })
                                .hover(|s| s.bg(move || theme().accent))
                                .focus_visible(|s| s.border_1().border_color(move || theme().ring))
                                .child(
                                    text(move || t!(label_key))
                                        .font_family(app_ui_font_family)
                                        .text_left()
                                        .line_height(LineHeight::Multiple(1.35))
                                        .text_size(px(12.5))
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(move || {
                                            if selected {
                                                theme().accent_foreground
                                            } else {
                                                theme().popover_foreground
                                            }
                                        }),
                                )
                                .child(when(
                                    move || selected,
                                    move || check_mark(13.0, move || theme().primary),
                                )),
                        )
                    })
                    .into_element()
            });

            view()
                .w(px(190.0))
                .p(px(6.0))
                .gap(px(4.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .font_family(app_ui_font_family)
                .text_left()
                .line_height(LineHeight::Multiple(1.35))
                .shadow_lg()
                .child(search_row)
                .child(fmt_list)
        });

    let divider = move || view().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(border_col);

    let wrap_btn = button()
        .accessibility_label(move || {
            Some(SharedString::from(if wrapped.get() {
                t!("markdown.code.unwrap_lines")
            } else {
                t!("markdown.code.wrap_lines")
            }))
        })
        .on_press(move || wrapped.update(|w| *w = !*w))
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(md_card_icon_reactive(
            move || {
                if wrapped.get() {
                    MdCardIcon::CodeUnwrap
                } else {
                    MdCardIcon::CodeWrap
                }
            },
            14.0,
            muted_fg,
        ))
        .child(
            text(move || {
                if wrapped.get() {
                    t!("markdown.code.unwrap_lines")
                } else {
                    t!("markdown.code.wrap_lines")
                }
            })
            .font_family(app_ui_font_family)
            .text_left()
            .line_height(LineHeight::Multiple(1.35))
            .text_size(px(12.0))
            .text_color(muted_fg),
        );

    let data_for_copy = Arc::clone(&table_data);
    let raw_for_copy = raw_md.clone();
    let copy_btn = button()
        .accessibility_label(move || {
            Some(SharedString::from(if copied.get() {
                t!("markdown.code.copied")
            } else {
                t!("markdown.code.copy")
            }))
        })
        .on_press(move || {
            let fmt = untracked(|| copy_format.get());
            let formatted = match data_for_copy.as_ref() {
                Some(data) => format_markdown_table(&data.headers, &data.rows, &data.aligns, fmt),
                None => raw_for_copy.to_string(),
            };
            drop(set_clipboard_text(formatted));
            copied.set(true);
            if let Some(prev) = copy_timer.replace(None) {
                prev.cancel();
            }
            let handle = card_owner.run(|| {
                set_timeout(Duration::from_millis(1800), move || {
                    let _ = copy_timer.try_with(|slot| *slot = None);
                    let _ = copied.try_set(false);
                })
            });
            copy_timer.replace(Some(handle));
        })
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .child(md_card_icon_reactive(
            move || {
                if copied.get() {
                    MdCardIcon::CodeCheck
                } else {
                    MdCardIcon::CodeCopy
                }
            },
            14.0,
            move || {
                if copied.get() {
                    copied_fg()
                } else {
                    muted_fg()
                }
            },
        ))
        .child(
            text(move || {
                if copied.get() {
                    t!("markdown.code.copied")
                } else {
                    t!("markdown.code.copy")
                }
            })
            .font_family(app_ui_font_family)
            .text_left()
            .line_height(LineHeight::Multiple(1.35))
            .text_size(px(12.0))
            .text_color(move || {
                if copied.get() {
                    copied_fg()
                } else {
                    muted_fg()
                }
            }),
        );

    let header = view()
        .w_full()
        .h(px(34.0))
        .px(px(12.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .bg(header_bg)
        .border_b_1()
        .border_color(border_col)
        .font_family(app_ui_font_family)
        .text_left()
        .line_height(LineHeight::Multiple(1.35))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(md_card_icon(MdCardIcon::TableCard, 14.0, muted_fg))
                .child(
                    text(move || t!("markdown.table.title"))
                        .font_family(app_ui_font_family)
                        .text_left()
                        .line_height(LineHeight::Multiple(1.35))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg),
                )
                .child(when(
                    move || col_count > 0,
                    move || {
                        text(format!("{row_count} x {col_count}"))
                            .font_family(app_ui_font_family)
                            .text_left()
                            .line_height(LineHeight::Multiple(1.35))
                            .text_size(px(11.0))
                            .tabular_nums()
                            .text_color(move || {
                                surface_palette.get().muted_ink_color().opacity(0.75)
                            })
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(fmt_dropdown)
                .child(divider())
                .child(wrap_btn)
                .child(divider())
                .child(copy_btn),
        );

    let body = dynamic(move || {
        // Provide `EcclesiaScaledCodePlugin` without `EcclesiaTablePlugin` inside this child scope
        // so the inner `TextView` renders NSH's rich native Markdown table without re-entering
        // `EcclesiaTablePlugin` while still scaling inline code proportionally.
        provide_context(MarkdownPlugins::new().with(EcclesiaScaledCodePlugin));
        let is_wrapped = wrapped.get();
        let base_styles = if is_wrapped {
            markdown_table_card_wrapped_styles(&raw_md)
        } else {
            markdown_table_unwrapped_styles(&raw_md)
        };
        let styles = move || {
            let mut styles = base_styles.clone();
            let body_px = (ctx.body_font_px)();
            let mono_px = (ctx.mono_font_px)();
            let table_mono_px = scaled_mono_font_px(table_body_font_px(body_px), body_px, mono_px);
            let code_style = PartStyle(Style::from(
                StyleRefinement::default().text_size(px(table_mono_px)),
            ));
            styles.code = Some(code_style.clone());
            styles.keyboard = Some(code_style);
            styles
        };
        let table_math_ctx = MarkdownMathContext {
            math_font_px: move || {
                let body = (ctx.body_font_px)();
                let math = (ctx.math_font_px)();
                if body.is_finite() && body > 0.0 && math.is_finite() && math > 0.0 {
                    (table_body_font_px(body) * (math / body)).max(6.0)
                } else {
                    math
                }
            },
            mono_font_size: move || {
                let body = (ctx.body_font_px)();
                let mono = (ctx.mono_font_px)();
                px(scaled_mono_font_px(table_body_font_px(body), body, mono))
            },
            mono_font_family: ctx.mono_font_family,
            ink_fg: move || surface_palette.get().ink_color(),
            surface_muted_bg: move || surface_palette.get().surface_muted_color(),
            border_col,
        };
        if is_wrapped {
            text_view()
                .markdown(Some(raw_md.clone()))
                .styles(styles)
                .selectable(true)
                .links(TextViewLinks::Open)
                .table_scrollbar(true)
                .render_math(move |m: &TextViewMath| render_markdown_math(m, table_math_ctx))
                .render_custom(move |node: &CustomNode| render_markdown_custom_node(node, ctx))
                .into_element()
        } else {
            scroll()
                .horizontal()
                .fading_edge_length(Reactive::Static(nsh_core::FadingEdge::both(px(12.0))))
                .w_full()
                .child(
                    text_view()
                        .markdown(Some(raw_md.clone()))
                        .styles(styles)
                        .selectable(true)
                        .links(TextViewLinks::Open)
                        .table_scrollbar(false)
                        .render_math(move |m: &TextViewMath| {
                            render_markdown_math(m, table_math_ctx)
                        })
                        .render_custom(move |node: &CustomNode| {
                            render_markdown_custom_node(node, ctx)
                        }),
                )
                .into_element()
        }
    });

    view()
        .flex_col()
        .w_full()
        .my(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border_col)
        .bg(paper_bg)
        .overflow_hidden()
        .child(header)
        .child(body)
}

/// Virtualized native Markdown reader using NSH `virtual_list` + `TextView` (RaTeX math).
fn markdown_reader(state: MarkdownState, reading: Reading) -> impl IntoElement {
    let live = reading.live();
    let user_css = computed(move || {
        reading
            .read_custom_css()
            .map(|css| parse_markdown_user_css(&css))
            .unwrap_or_default()
    });
    let typography_flags = computed(move || {
        live.read(|s| {
            (
                s.flag(MARKDOWN_JUSTIFY_DOCUMENT).unwrap_or(false),
                s.flag(MARKDOWN_JUSTIFY_PARAGRAPHS).unwrap_or(false),
                s.flag(MARKDOWN_JUSTIFY_TABLES).unwrap_or(false),
                s.flag(MARKDOWN_HYPHENATE).unwrap_or(false),
                s.flag(MARKDOWN_LANDSCAPE_WIDE_TABLES).unwrap_or(false),
            )
        })
    });
    let md_margins = computed(move || reading.markdown_margins());

    let surface_palette = computed(move || {
        let base = reading.markdown_palette();
        let css = user_css.get();
        let paper = css.bg_color.unwrap_or(base.paper);
        let ink = css.text_color.unwrap_or(base.ink);
        let explicit_link = if css.bg_color.is_some() {
            None
        } else {
            base.link
        };
        MarkdownSurfacePalette::from_paper_ink(paper, ink, explicit_link, css.heading_color)
    });
    let paper_bg = move || surface_palette.get().paper_color();
    let ink_fg = move || surface_palette.get().ink_color();
    let heading_fg = move || surface_palette.get().heading_ink_color();
    let muted_fg = move || surface_palette.get().muted_ink_color();
    let blockquote_fg = move || surface_palette.get().blockquote_ink_color();
    let link_fg = move || surface_palette.get().link_color();
    let link_underline_fg = move || surface_palette.get().link_underline_color();
    let on_link_fg = move || surface_palette.get().on_link_color();
    let surface_muted_bg = move || surface_palette.get().surface_muted_color();
    let code_pill_bg = move || surface_palette.get().code_pill_bg_color();
    let border_col = move || surface_palette.get().border_color();
    let strong_border_col = move || surface_palette.get().strong_border_color();
    let highlight_bg = move || surface_palette.get().highlight_bg_color();
    let cross_polarity_code = computed(move || {
        let app_scheme_is_dark =
            rgb_is_dark(crate::theme::rgb(AdaptiveColor::rgb(0xffffff, 0x000000)));
        let paper_is_dark = surface_palette.with(|p| p.is_dark);
        paper_is_dark != app_scheme_is_dark
    });
    let body_font_px = move || {
        // Keep Markdown document typography independent of the UI font-size scale so changing UI font
        // size scales interface controls without distorting explicit document point sizes.
        let ui_scale = nsh_core::prelude::font_scale().max(0.25);
        if let Some(css_px) = user_css.with(|c| c.body_size_px) {
            return css_px / ui_scale;
        }
        let pt = live.read(resolve_markdown_font_size_pt);
        // Convert typographic points (72 pt/in) to 96-DPI logical pixels for crisp screen reading.
        (pt * (96.0 / 72.0)) / ui_scale
    };
    let body_font_size = move || px(body_font_px());
    let mono_font_px = move || {
        if let Some(raw) = live
            .read(|s| s.number(REFLOW_MONO_FONT_SIZE))
            .filter(|v| v.is_finite())
        {
            let ui_scale = nsh_core::prelude::font_scale().max(0.25);
            return (clamp_mono_font_size(raw) * (96.0 / 72.0)) / ui_scale;
        }
        body_font_px() * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE
    };
    let mono_font_size = move || px(mono_font_px());
    let math_font_px = move || {
        if let Some(raw) = live
            .read(|s| s.number(MARKDOWN_MATH_FONT_SIZE))
            .filter(|v| v.is_finite())
        {
            let ui_scale = nsh_core::prelude::font_scale().max(0.25);
            return (clamp_math_font_size(raw) * (96.0 / 72.0)) / ui_scale;
        }
        body_font_px()
    };
    let table_font_size = move || px(table_body_font_px(body_font_px()));
    let table_header_font_size = move || px(table_header_font_px(body_font_px()));
    let small_font_size = move || px(small_text_font_px(body_font_px()));
    let h1_font_size = move || px(heading_font_px(body_font_px(), 1));
    let h2_font_size = move || px(heading_font_px(body_font_px(), 2));
    let h3_font_size = move || px(heading_font_px(body_font_px(), 3));
    let body_line_height =
        move || LineHeight::Multiple(user_css.with(|c| c.line_height_multiple).unwrap_or(1.65));
    let body_font_family = move || {
        if let Some(fam) = user_css.with(|c| c.body_font.clone()) {
            return Some(fam);
        }
        live.read(|s| {
            s.text(MARKDOWN_PREVIEW_FONT_FAMILY)
                .or_else(|| s.text(REFLOW_FONT_FAMILY))
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(|f| SharedString::from(f.to_owned()))
        })
    };
    let mono_font_family = move || {
        if let Some(fam) = user_css.with(|c| c.mono_font.clone()) {
            return Some(fam);
        }
        live.read(|s| {
            s.text(REFLOW_MONO_FONT_FAMILY)
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(|f| SharedString::from(f.to_owned()))
        })
    };
    // Memoize font families and typography settings so unrelated settings changes never remount
    // `virtual_list` or reset scroll position.
    let font_families = computed(move || (body_font_family(), mono_font_family()));
    // Reactive closure (not a static `SharedString`) so it runs AFTER NSH `TextView`'s built-in
    // reactive `mono_font` binding on `CodeBlockCode`, `Code`, and `Keyboard` and always wins.
    let mono_font_for_parts = move || {
        font_families
            .get()
            .1
            .or_else(|| theme().font_mono.clone())
            .unwrap_or_else(|| SharedString::from("monospace"))
    };
    let parts = TextViewParts::new()
        .part(TextViewPart::Root, move |s| {
            let (justify_doc, _, _, _, _) = typography_flags.get();
            let css = user_css.get();
            let mut s = s
                .text_size(body_font_size)
                .line_height(body_line_height)
                .text_color(ink_fg);
            if let Some(family) = font_families.get().0 {
                s = s.font_family(move || family.clone());
            }
            let align = if justify_doc {
                Some(CssTextAlign::Justify)
            } else {
                css.body_align
            };
            apply_text_align(s, align)
        })
        .part(TextViewPart::Paragraph, move |s| {
            let (justify_doc, justify_para, _, _, _) = typography_flags.get();
            let align = if justify_doc || justify_para {
                Some(CssTextAlign::Justify)
            } else {
                user_css.with(|c| c.para_align)
            };
            apply_text_align(s, align)
        })
        .part(TextViewPart::ListItemContent, move |s| {
            let (justify_doc, justify_para, _, _, _) = typography_flags.get();
            let align = if justify_doc || justify_para {
                Some(CssTextAlign::Justify)
            } else {
                user_css.with(|c| c.para_align)
            };
            apply_text_align(s, align)
        })
        .part(TextViewPart::ListMarker, move |s| s.text_color(muted_fg))
        .part(TextViewPart::TaskMarker, move |s| s.border_color(muted_fg))
        .part(TextViewPart::TaskMarkerChecked, move |s| {
            s.bg(link_fg).border_color(link_fg).text_color(on_link_fg)
        })
        .part(TextViewPart::Blockquote, move |s| {
            let (justify_doc, justify_para, _, _, _) = typography_flags.get();
            let align = if justify_doc || justify_para {
                Some(CssTextAlign::Justify)
            } else {
                user_css.with(|c| c.para_align)
            };
            apply_text_align(
                s.text_color(blockquote_fg).border_color(strong_border_col),
                align,
            )
        })
        .part(TextViewPart::Alert, move |s| s.text_color(ink_fg))
        .part(TextViewPart::AlertNote, move |s| {
            s.border_color(move || {
                let p = surface_palette.get();
                p.alert_border_color(p.alert_note)
            })
            .bg(move || {
                let p = surface_palette.get();
                p.alert_bg_color(p.alert_note)
            })
        })
        .part(TextViewPart::AlertTip, move |s| {
            s.border_color(move || {
                let p = surface_palette.get();
                p.alert_border_color(p.alert_tip)
            })
            .bg(move || {
                let p = surface_palette.get();
                p.alert_bg_color(p.alert_tip)
            })
        })
        .part(TextViewPart::AlertImportant, move |s| {
            s.border_color(move || {
                let p = surface_palette.get();
                p.alert_border_color(p.alert_important)
            })
            .bg(move || {
                let p = surface_palette.get();
                p.alert_bg_color(p.alert_important)
            })
        })
        .part(TextViewPart::AlertWarning, move |s| {
            s.border_color(move || {
                let p = surface_palette.get();
                p.alert_border_color(p.alert_warning)
            })
            .bg(move || {
                let p = surface_palette.get();
                p.alert_bg_color(p.alert_warning)
            })
        })
        .part(TextViewPart::AlertCaution, move |s| {
            s.border_color(move || {
                let p = surface_palette.get();
                p.alert_border_color(p.alert_caution)
            })
            .bg(move || {
                let p = surface_palette.get();
                p.alert_bg_color(p.alert_caution)
            })
        })
        .part(TextViewPart::Rule, move |s| {
            s.border_color(strong_border_col)
        })
        .part(TextViewPart::Link, move |s| {
            s.text_color(link_fg)
                .text_decoration_color(link_underline_fg)
        })
        .part(TextViewPart::FootnoteReference, move |s| {
            s.text_color(link_fg)
        })
        .part(TextViewPart::FootnoteLabel, move |s| s.text_color(muted_fg))
        .part(TextViewPart::Highlight, move |s| s.bg(highlight_bg))
        .part(TextViewPart::Table, move |s| {
            s.text_size(table_font_size)
                .line_height(LineHeight::Multiple(1.55))
        })
        .part(TextViewPart::TableGrid, move |s| s.border_color(border_col))
        .part(TextViewPart::TableHead, move |s| s.bg(surface_muted_bg))
        .part(TextViewPart::TableCell, move |s| {
            let (justify_doc, _, justify_tables, _, _) = typography_flags.get();
            let align = if justify_doc || justify_tables {
                Some(CssTextAlign::Justify)
            } else {
                user_css.with(|c| c.table_align)
            };
            apply_text_align(
                s.border_color(border_col)
                    .text_color(ink_fg)
                    .text_size(table_font_size)
                    .line_height(LineHeight::Multiple(1.55)),
                align,
            )
        })
        .part(TextViewPart::TableHeaderCell, move |s| {
            let (justify_doc, _, justify_tables, _, _) = typography_flags.get();
            let align = if justify_doc || justify_tables {
                Some(CssTextAlign::Justify)
            } else {
                user_css.with(|c| c.table_align)
            };
            apply_text_align(
                s.border_color(border_col)
                    .text_color(muted_fg)
                    .text_size(table_header_font_size)
                    .line_height(LineHeight::Multiple(1.45)),
                align,
            )
        })
        .part(TextViewPart::Heading, move |s| s.text_color(heading_fg))
        .part(TextViewPart::Heading1, move |s| {
            s.text_size(h1_font_size)
                .line_height(LineHeight::Multiple(1.25))
        })
        .part(TextViewPart::Heading2, move |s| {
            s.text_size(h2_font_size)
                .line_height(LineHeight::Multiple(1.35))
        })
        .part(TextViewPart::Heading3, move |s| {
            s.text_size(h3_font_size)
                .line_height(LineHeight::Multiple(1.35))
        })
        .part(TextViewPart::Heading4, move |s| {
            s.text_size(body_font_size)
                .line_height(LineHeight::Multiple(1.35))
        })
        .part(TextViewPart::Heading5, move |s| {
            s.text_size(body_font_size)
                .line_height(LineHeight::Multiple(1.35))
        })
        .part(TextViewPart::Heading6, move |s| {
            s.text_size(body_font_size)
                .line_height(LineHeight::Multiple(1.35))
        })
        .part(TextViewPart::CodeBlock, move |s| {
            s.bg(surface_muted_bg)
                .border_color(border_col)
                .text_size(mono_font_size)
                .line_height(LineHeight::Multiple(1.6))
                .font_family(mono_font_for_parts)
        })
        .part(TextViewPart::CodeBlockCode, move |s| {
            s.text_left()
                .text_color(ink_fg)
                .text_size(mono_font_size)
                .line_height(LineHeight::Multiple(1.6))
                .font_family(mono_font_for_parts)
        })
        .part(TextViewPart::Code, move |s| {
            s.text_left()
                .bg(code_pill_bg)
                .text_color(ink_fg)
                .text_size(mono_font_size)
                .font_family(mono_font_for_parts)
        })
        .part(TextViewPart::Keyboard, move |s| {
            s.bg(code_pill_bg)
                .text_color(ink_fg)
                .text_size(mono_font_size)
                .font_family(mono_font_for_parts)
        })
        .part(TextViewPart::Summary, move |s| s.text_color(ink_fg))
        .part(TextViewPart::SummaryMarker, move |s| s.text_color(muted_fg))
        .part(TextViewPart::MathBlock, move |s| s.text_color(ink_fg))
        .part(TextViewPart::Footnotes, move |s| {
            s.text_color(muted_fg)
                .text_size(small_font_size)
                .line_height(LineHeight::Multiple(1.6))
        })
        .part(TextViewPart::Small, move |s| s.text_size(small_font_size));

    let effective_margins_px = computed(move || {
        let m = md_margins.get();
        let css_m = user_css.with(|c| c.page_margins_pt);
        let to_px =
            |opt: Option<f32>, fallback_px: f32| opt.map_or(fallback_px, |pt| pt * (96.0 / 72.0));
        let top_opt = m.top_pt.or(css_m.top_pt);
        let right_opt = m.right_pt.or(css_m.right_pt);
        let bottom_opt = m.bottom_pt.or(css_m.bottom_pt);
        let left_opt = m.left_pt.or(css_m.left_pt);
        let has_custom_h = left_opt.is_some() || right_opt.is_some();
        (
            to_px(top_opt, 20.0),
            to_px(right_opt, 28.0),
            to_px(bottom_opt, 48.0),
            to_px(left_opt, 28.0),
            has_custom_h,
        )
    });

    let active_ranges = computed(move || {
        let layout = state.layout();
        let ranges = state.chunk_ranges.get();
        if layout == MarkdownLayout::Single || ranges.len() >= 2 {
            return ranges;
        }
        // Short single-chunk documents split at ~1.8 KB when switching into Facing/Book/Grid.
        let src = state.source.get();
        if src.trim().is_empty() {
            ranges
        } else {
            Arc::new(split_markdown_ranges(&src, MULTI_COLUMN_CHUNK_BYTES))
        }
    });
    let render_cache = stored(RenderChunkCache::default());
    let count = move || {
        let layout = state.layout();
        let len = active_ranges.with(|r| r.len());
        layout_row_count(len, layout)
    };
    let estimated_row_height = move || {
        let font_px = body_font_px();
        let (chunk_count, avg_bytes) = active_ranges.with(|ranges| {
            let sampled = ranges.len().min(16);
            if sampled == 0 {
                return (0usize, 0u64);
            }
            let total: u64 = ranges
                .iter()
                .take(sampled)
                .map(|r| r.end.saturating_sub(r.start))
                .sum();
            (ranges.len(), total / sampled as u64)
        });
        if chunk_count == 0 {
            return px(480.0);
        }
        let size_factor = (avg_bytes as f32 / VIRTUAL_CHUNK_BYTES as f32).clamp(0.25, 1.5);
        let font_factor = (font_px / 16.0).clamp(0.75, 2.5);
        let layout_factor = match state.layout.get() {
            MarkdownLayout::Single => 1.0,
            MarkdownLayout::Facing | MarkdownLayout::Book => 1.15,
            MarkdownLayout::Grid => 1.25,
        };
        px((920.0 * size_factor * font_factor * layout_factor).clamp(240.0, 1600.0))
    };
    let sheet_backdrop = move || {
        let multi = state.layout() != MarkdownLayout::Single;
        if multi || !state.is_continuous() {
            surface_palette.get().sheet_backdrop_color()
        } else {
            paper_bg()
        }
    };

    let min_content_w = computed(move || {
        let font_pt = live.read(resolve_markdown_font_size_pt);
        let css_max = user_css.with(|c| c.max_width_px);
        markdown_min_content_width(state.layout.get(), font_pt, css_max)
    });

    let custom_pygments_path = computed(move || {
        live.read(|s| {
            s.text(MARKDOWN_PYGMENTS_PATH)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
    });
    let code_style =
        computed(move || live.read(|s| PygmentsStyle::parse(s.text(MARKDOWN_CODE_STYLE))));
    let initial_langs: Arc<Vec<CodeLanguage>> = {
        let builtin = builtin_languages();
        let path_now = untracked(|| custom_pygments_path.get());
        if let Some(cached) = cached_pygments_languages(path_now.as_deref()) {
            Arc::new(merge_languages(builtin, &cached))
        } else {
            Arc::new(builtin.to_vec())
        }
    };
    let available_langs: Signal<Arc<Vec<CodeLanguage>>> = signal(initial_langs);
    let lang_load_gen = stored(0u64);
    let reader_owner = Owner::current();
    effect(move || {
        let custom = custom_pygments_path.get();
        let builtin = builtin_languages();
        if let Some(cached) = cached_pygments_languages(custom.as_deref()) {
            available_langs.set(Arc::new(merge_languages(builtin, &cached)));
            return;
        }
        let seq = lang_load_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        reader_owner.run(|| {
            spawn(async move {
                let loaded = blocking(move || load_pygments_languages(custom.as_deref())).await;
                if lang_load_gen.try_with(|g| *g) != Some(seq) {
                    return;
                }
                if let Ok(pyg_langs) = loaded
                    && !pyg_langs.is_empty()
                {
                    let merged = merge_languages(builtin_languages(), &pyg_langs);
                    let _ = available_langs.try_set(Arc::new(merged));
                }
            });
        });
    });

    // Provide reactive `TextViewParts`, `EcclesiaTablePlugin`, and cross-polarity
    // `CodeHighlighter` scoped cleanly to this reader subtree.
    view()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .focusable(true)
        .element_ref(&state.focus_ref)
        .bg(sheet_backdrop)
        .child(dynamic(move || {
            // Re-provide `TextViewParts` whenever fonts, justification, hyphenation, landscape-table,
            // custom CSS, or paper-vs-app polarity changes so the live Markdown document updates
            // immediately without remounting on same-polarity theme switches.
            let _ = font_families.get();
            let _ = typography_flags.get();
            let _ = user_css.get();
            let cross_polarity = cross_polarity_code.get();
            provide_context(parts.clone());
            provide_context(
                MarkdownPlugins::new()
                    .with(EcclesiaTablePlugin)
                    .with(EcclesiaScaledCodePlugin),
            );
            if cross_polarity {
                provide_context(cross_polarity_code_highlighter(surface_palette));
            }
            let is_framed_sheet =
                move || state.layout.get() != MarkdownLayout::Single || !state.continuous.get();
            let list_ref = state.list_ref;
            let hscroll_ref = state.hscroll_ref;
            watch_scroll(
                move || list_ref.node(),
                move |e: &ScrollEvent| {
                    let _ = state.v_scroll.try_with(|m| {
                        m.offset = e.offset.y.0;
                        if e.content_size.height.0 > 0.0 {
                            m.content = e.content_size.height.0;
                        }
                        if e.size.height.0 > 0.0 {
                            m.viewport = e.size.height.0;
                        }
                    });
                },
            );
            watch_scroll(
                move || hscroll_ref.node(),
                move |e: &ScrollEvent| {
                    let _ = state.h_scroll.try_with(|m| {
                        m.offset = e.offset.x.0;
                        if e.content_size.width.0 > 0.0 {
                            m.content = e.content_size.width.0;
                        }
                        if e.size.width.0 > 0.0 {
                            m.viewport = e.size.width.0;
                        }
                    });
                },
            );
            let list = list(count, move |pos| {
                let slot_chunk = move |slot: usize| {
                    computed(move || {
                        let row_idx = pos.index();
                        let layout = state.layout();
                        let hyphenate = typography_flags.get().3;
                        let doc_gen = state.doc_gen.get();
                        let (chunk_idx, range) = active_ranges.with(|ranges| {
                            let idx = layout_row_chunk(ranges.len(), layout, row_idx, slot)?;
                            Some((idx, ranges.get(idx)?.clone()))
                        })?;
                        // Key cache by `(doc_gen ^ layout_tag)` so short docs that resplit in
                        // multi-column layout never serve stale single-column slices.
                        let cache_gen = doc_gen.wrapping_mul(4).wrapping_add(layout as u64);
                        render_cache.with(|cache| {
                            cache.get_or_prepare(cache_gen, hyphenate, chunk_idx, || {
                                state
                                    .backing
                                    .with(|backing| backing.prepare_chunk(range, hyphenate))
                            })
                        })
                    })
                };
                let col0 = slot_chunk(0);
                let col1 = slot_chunk(1);
                let col2 = slot_chunk(2);
                let has_col1 = move || col1.with(Option::is_some);
                let has_col2 = move || col2.with(Option::is_some);
                let is_framed =
                    move || state.layout.get() != MarkdownLayout::Single || !state.continuous.get();
                let page_cell = move |chunk: Memo<Option<SharedString>>| {
                    let styles =
                        computed(move || chunk.with(|c| markdown_table_styles(c.as_deref())));
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .bg(paper_bg)
                        .rounded(move || px(if is_framed() { 6.0 } else { 0.0 }))
                        .border(move || px(if is_framed() { 1.0 } else { 0.0 }))
                        .border_color(border_col)
                        .pt(move || {
                            px(if is_framed() {
                                effective_margins_px.get().0
                            } else {
                                0.0
                            })
                        })
                        .pr(move || {
                            px(if is_framed() {
                                effective_margins_px.get().1
                            } else {
                                0.0
                            })
                        })
                        .pb(move || {
                            px(if is_framed() {
                                effective_margins_px.get().2.min(288.0)
                            } else {
                                0.0
                            })
                        })
                        .pl(move || {
                            px(if is_framed() {
                                effective_margins_px.get().3
                            } else {
                                0.0
                            })
                        })
                        .child(
                            text_view()
                                .markdown(move || chunk.get())
                                .styles(move || styles.get())
                                .selectable(true)
                                .links(TextViewLinks::Open)
                                .render_code_block(move |code: &CodeBlock| {
                                    render_markdown_code_block(
                                        code,
                                        CodeCardContext {
                                            surface_palette,
                                            available_langs,
                                            custom_pygments_path,
                                            code_style,
                                            mono_font_size,
                                            mono_font_family: mono_font_for_parts,
                                        },
                                    )
                                })
                                .render_math(move |m: &TextViewMath| {
                                    render_markdown_math(
                                        m,
                                        MarkdownMathContext {
                                            math_font_px,
                                            mono_font_size,
                                            mono_font_family: mono_font_for_parts,
                                            ink_fg,
                                            surface_muted_bg,
                                            border_col,
                                        },
                                    )
                                })
                                .render_custom(move |node: &CustomNode| {
                                    render_markdown_custom_node(
                                        node,
                                        CustomNodeContext {
                                            surface_palette,
                                            body_font_px,
                                            mono_font_px,
                                            math_font_px,
                                            mono_font_family: mono_font_for_parts,
                                        },
                                    )
                                }),
                        )
                };
                let row_table_cols = computed(move || {
                    let c0 = col0.with(|c| c.as_deref().map_or(0, chunk_table_column_count));
                    let c1 = col1.with(|c| c.as_deref().map_or(0, chunk_table_column_count));
                    let c2 = col2.with(|c| c.as_deref().map_or(0, chunk_table_column_count));
                    c0.max(c1).max(c2)
                });
                let row_max_w = move || {
                    let (_, _, _, _, has_custom_h) = effective_margins_px.get();
                    let landscape_wide = typography_flags.get().4;
                    let table_cols = row_table_cols.get();
                    if state.full_width.get() {
                        return Length::Auto;
                    }
                    if let Some(pct) = reading.markdown_width_percent()
                        && state.layout.get() == MarkdownLayout::Single
                    {
                        if pct >= 99.5 {
                            return Length::Auto;
                        }
                        return Length::from(relative((pct / 100.0).clamp(0.30, 1.0)));
                    }
                    if table_cols > 0 {
                        if landscape_wide || has_custom_h || table_cols >= 5 {
                            return Length::Auto;
                        }
                        return match state.layout.get() {
                            MarkdownLayout::Single => Length::from(px(860.0)),
                            MarkdownLayout::Facing | MarkdownLayout::Book => {
                                Length::from(px(1440.0))
                            }
                            MarkdownLayout::Grid => Length::Auto,
                        };
                    }
                    if let Some(css_mw) = user_css.with(|c| c.max_width_px) {
                        return Length::from(px(css_mw));
                    }
                    if has_custom_h && !is_framed() {
                        return Length::Auto;
                    }
                    match state.layout.get() {
                        MarkdownLayout::Single => Length::from(px(860.0)),
                        MarkdownLayout::Facing | MarkdownLayout::Book => Length::from(px(1440.0)),
                        MarkdownLayout::Grid => Length::Auto,
                    }
                };
                view()
                    .w_full()
                    .items_center()
                    .pl(move || {
                        px(if is_framed() {
                            20.0
                        } else {
                            effective_margins_px.get().3
                        })
                    })
                    .pr(move || {
                        px(if is_framed() {
                            20.0
                        } else {
                            effective_margins_px.get().1
                        })
                    })
                    .py(move || px(if is_framed() { 10.0 } else { 6.0 }))
                    .child(
                        view()
                            .w_full()
                            .max_w(row_max_w)
                            .flex_row()
                            .items_stretch()
                            .gap(px(16.0))
                            .child(page_cell(col0))
                            .child(when(has_col1, move || page_cell(col1)))
                            .child(when(has_col2, move || page_cell(col2))),
                    )
            })
            .element_ref(&list_ref)
            .estimated_item_size(estimated_row_height)
            .scrollbar(false)
            .header(view().h(move || {
                px(if is_framed_sheet() {
                    12.0
                } else {
                    effective_margins_px.get().0
                })
            }))
            .footer(view().h(move || {
                px(if is_framed_sheet() {
                    24.0
                } else {
                    effective_margins_px.get().2
                })
            }))
            .empty(
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .child(when(
                        move || !state.loading.get(),
                        move || {
                            text(move || t!("markdown.empty"))
                                .text_size(px(14.0))
                                .text_color(muted_fg)
                        },
                    )),
            )
            .flex_1()
            .size_full();
            let h_scroller = scroll()
                .horizontal()
                .scrollbar(false)
                .element_ref(&hscroll_ref)
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(
                    view()
                        .w_full()
                        .min_w(move || px(min_content_w.get()))
                        .h_full()
                        .min_h(px(0.0))
                        .child(list),
                );
            view()
                .relative()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(h_scroller)
                .child(crate::scroll_bar::surface_vertical_scrollbar(
                    list_ref,
                    move || surface_palette.with(|p| p.is_dark),
                ))
                .child(crate::scroll_bar::surface_horizontal_scrollbar(
                    hscroll_ref,
                    move || surface_palette.with(|p| p.is_dark),
                ))
        }))
}

/// Rope-backed Markdown source editor using NSH `Editor` with soft-wrap and system font support.
fn markdown_editor(state: MarkdownState, live: crate::settings::Live) -> impl IntoElement {
    let editor_font = move || {
        live.read(|s| {
            s.text(MARKDOWN_EDITOR_FONT_FAMILY)
                .or_else(|| s.text(REFLOW_MONO_FONT_FAMILY))
                .or_else(|| s.text(REFLOW_FONT_FAMILY))
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(|f| SharedString::from(f.to_owned()))
        })
    };
    let editor_font_size = move || {
        let ui_scale = nsh_core::prelude::font_scale().max(0.25);
        let pt = live.read(resolve_editor_font_size_pt);
        px((pt * (96.0 / 72.0)) / ui_scale)
    };
    let editor_line_height = move || {
        let sz = editor_font_size().0;
        px((sz * 1.55).round())
    };
    view()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(move || theme().background)
        .child(dynamic(move || {
            let _rev = state.editor_rev.get();
            let initial = untracked(|| state.source.get());
            editor()
                .component_ref(&state.editor_ref)
                .default_value(Some(initial))
                .language(Some(SharedString::from("markdown")))
                .read_only(move || state.is_edit_locked())
                .soft_wrap(true)
                .line_numbers(true)
                .font_family(editor_font)
                .font_size(editor_font_size)
                .line_height(editor_line_height)
                .on_change(move |value: &SharedString| state.apply_edit(value.clone()))
                .flex_1()
                .size_full()
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_latex_environments_wraps_bare_align_and_skips_code_fences() {
        let input = concat!(
            "Intro $x^2$.\n\n",
            "\\begin{align}\n",
            "a &= b + c \\\\\n",
            "d &= e\n",
            "\\end{align}\n\n",
            "```latex\n",
            "\\begin{align}\n",
            "raw = 1\n",
            "\\end{align}\n",
            "```\n\n",
            "$$\n\\begin{equation}\ny = 2\n\\end{equation}\n$$\n",
        );
        let out = normalize_latex_environments(input);
        assert!(out.contains("$$\n\\begin{align}\na &= b + c \\\\\nd &= e\n\\end{align}\n$$"));
        assert!(out.contains("```latex\n\\begin{align}\nraw = 1\n\\end{align}\n```"));
        assert!(!out.contains("$$\n$$\n\\begin{equation}"));
    }

    #[test]
    fn normalize_latex_environments_handles_line_end_dollars_inline_backticks_and_single_line() {
        let input = concat!(
            "$$\\begin{align}\n",
            "u &= 1\n",
            "\\end{align}$$\n\n",
            "```foo``` is an inline code span, not a fence.\n\n",
            "\\begin{equation}x = 1\\end{equation}\n\n",
            "$$\n",
            "v = 2 $$\n\n",
            "\\begin{gather*}\n",
            "w = 3\n",
            "\\end{gather*}\n",
        );
        let out = normalize_latex_environments(input);
        // Existing $$...$$ block closed at end of line stays intact and closes cleanly.
        assert!(out.contains("$$\\begin{align}\nu &= 1\n\\end{align}$$"));
        assert!(!out.contains("$$\n$$\\begin{align}"));
        // Single-line bare environment after inline triple-backticks is wrapped.
        assert!(out.contains("$$\n\\begin{equation}x = 1\\end{equation}\n$$\n"));
        // Bare environment after `v = 2 $$` is wrapped (dollar block properly closed).
        assert!(out.contains("$$\n\\begin{gather*}\nw = 3\n\\end{gather*}\n$$\n"));
    }

    #[test]
    fn normalize_latex_environments_closes_unclosed_environment() {
        let input = "\\begin{align}\na = b";
        let out = normalize_latex_environments(input);
        assert_eq!(out, "$$\n\\begin{align}\na = b\n$$\n");
    }

    #[test]
    fn split_markdown_for_reader_keeps_bare_latex_and_bracket_math_intact() {
        let mut md = String::new();
        // Pad past the 1024-byte chunk target before opening a bare align block with blank lines.
        for i in 0..40 {
            md.push_str(&format!(
                "Paragraph line {i} with enough text to exceed the target.\n"
            ));
        }
        md.push_str("\n\\begin{align}\n");
        for i in 0..30 {
            md.push_str(&format!("x_{i} &= y_{i} + z_{i} \\\\\n\n"));
        }
        md.push_str("\\end{align}\n\n");
        md.push_str("\\[\n");
        for i in 0..30 {
            md.push_str(&format!("a_{i} + b_{i} = c_{i}\n\n"));
        }
        md.push_str("\\]\n\nAfter math.\n");

        let slices = split_markdown_for_reader(&md, 1024);
        assert!(
            slices.len() >= 2,
            "expected multiple chunks, got {}",
            slices.len()
        );
        for slice in &slices {
            assert_eq!(
                slice.matches("\\begin{align}").count(),
                slice.matches("\\end{align}").count(),
                "split mid-align block: {slice}"
            );
            assert_eq!(
                slice.matches("\\[").count(),
                slice.matches("\\]").count(),
                "split mid-bracket-math block: {slice}"
            );
        }
    }

    #[test]
    fn chunk_markdown_for_view_splits_large_source_rapidly_without_breaking_blocks() {
        let mut md = String::with_capacity(200 * 1024);
        for i in 0..400 {
            md.push_str(&format!(
                "## Section {i}\n\nInline math $x_{i}^2 + y_{i}^2 = z_{i}^2$ and prose.\n\n$$\n\\sum_{{k=1}}^{{{i}}} k = \\frac{{{i}({i}+1)}}{{2}}\n$$\n\n"
            ));
        }
        let chunks = chunk_markdown_for_view(&md);
        assert!(
            chunks.len() >= 10,
            "expected >= 10 virtual chunks, got {}",
            chunks.len()
        );
        for chunk in &chunks {
            let opens = chunk.matches("$$").count();
            assert_eq!(
                opens % 2,
                0,
                "chunk split inside $$ display math block: {chunk}"
            );
        }
    }

    #[test]
    fn write_bytes_atomic_writes_cleanly_and_leaves_no_tmp_on_error() {
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-md-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        let target = dir.join("note.md");
        write_bytes_atomic(&target, b"# Hello\n").expect("initial atomic write");
        assert_eq!(fs::read(&target).expect("read initial"), b"# Hello\n");

        write_bytes_atomic(&target, b"# Updated\n").expect("overwrite atomic write");
        assert_eq!(fs::read(&target).expect("read updated"), b"# Updated\n");

        // No leftover `.tmp` files in `dir`.
        let leftover: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty(), "leftover tmp files: {leftover:?}");

        // Writing into a non-existent directory fails cleanly without panicking.
        let bad = dir.join("missing_subdir").join("fail.md");
        assert!(write_bytes_atomic(&bad, b"data").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    fn draft_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn shared_draft_store_preserves_saves_and_discards() {
        let _guard = draft_test_lock();
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-md-draft-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("draft.md");
        fs::write(&path, "original").expect("seed file");

        let saved = SharedString::from("original");
        let edited = SharedString::from("edited content");
        let ver1 = DiskVersion::of(&path).expect("version");
        upsert_draft(&path, &edited, &saved, Some(ver1));
        assert!(has_unsaved_draft(&path));
        assert_eq!(
            get_draft(&path).expect("draft").source.as_str(),
            "edited content"
        );

        assert!(save_draft_sync(&path));
        assert!(!has_unsaved_draft(&path));
        assert_eq!(
            fs::read_to_string(&path).expect("saved disk"),
            "edited content"
        );

        let edited2 = SharedString::from("discard me");
        let ver2 = DiskVersion::of(&path).expect("version 2");
        upsert_draft(&path, &edited2, &edited, Some(ver2));
        assert!(has_unsaved_draft(&path));
        discard_draft(&path);
        assert!(!has_unsaved_draft(&path));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn latin1_markdown_decodes_read_only_and_cannot_overwrite_original() {
        let _guard = draft_test_lock();
        static TEST_LATIN1_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-md-latin1-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let raw_latin1: &[u8] = b"caf\xe9 r\xe9sum\xe9\nline 2";
        let file = dir.join("latin1.md");
        fs::write(&file, raw_latin1).expect("seed latin-1 markdown");
        discard_draft(&file);
        unlock_path_read_only(&file);

        // Pure-Rust decoder verifies exact Latin-1 / CP1252 output and read-only classification.
        assert_eq!(
            decode_markdown_bytes(raw_latin1),
            DecodedMarkdown::ReadOnlyLegacy {
                text: "café résumé\nline 2".to_owned(),
                encoding: LegacyEncoding::Windows1252,
            }
        );
        // CP1252 high bytes (euro sign, smart quotes, em dash) decode accurately too.
        assert_eq!(
            decode_markdown_bytes(b"\x80\x93hi\x94\x97ok"),
            DecodedMarkdown::ReadOnlyLegacy {
                text: "\u{20AC}\u{201C}hi\u{201D}\u{2014}ok".to_owned(),
                encoding: LegacyEncoding::Windows1252,
            }
        );
        // UTF-8 BOM strips cleanly as editable UTF-8 while recording BOM presence; NUL bytes are rejected as binary.
        assert_eq!(
            decode_markdown_bytes(b"\xEF\xBB\xBF# Title\n"),
            DecodedMarkdown::Utf8 {
                text: "# Title\n".to_owned(),
                has_bom: true,
            }
        );
        assert_eq!(
            decode_markdown_bytes(b"abc\x00def"),
            DecodedMarkdown::BinaryOrUnreadable(BinaryReason::BinaryFile)
        );

        // Full MarkdownState headless check: opens read-only, blocks edits and saves, preserves disk.
        *TEST_LATIN1_PATH
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("latin1 path lock") = Some(file.clone());

        #[nsh_core::prelude::component]
        fn Latin1Probe() -> impl IntoElement {
            let path = TEST_LATIN1_PATH
                .get()
                .expect("latin1 path initialized")
                .lock()
                .expect("latin1 path lock")
                .clone()
                .expect("latin1 path set");
            let live = crate::settings::Live::new();
            let recent = crate::recent::RecentState::new();
            let pages = crate::goto::PageState::new();
            let tabs = TabState::new(crate::tabs::Tabs::default(), pages, live, recent);
            let md = MarkdownState::new(tabs);
            tabs.open_at(path, 0);

            let attempted = signal(false);
            effect(move || {
                if !md.loading.get() && md.read_only.get() && !untracked(|| attempted.get()) {
                    md.apply_edit(SharedString::from("MUST NOT OVERWRITE"));
                    let _ = md.save_now();
                    attempted.set(true);
                }
            });

            view().child(text(move || {
                let done = attempted.get();
                let ro = md.read_only.get();
                let locked = md.is_edit_locked();
                let dirty = md.is_dirty();
                let has_notice = md.read_only_notice.with(Option::is_some);
                let flat = md.source.get().replace('\n', "|");
                format!(
                    "verified={done} ro={ro} locked={locked} dirty={dirty} notice={has_notice} text={flat}"
                )
            }))
        }

        let root =
            nsh_core::element::Root::of::<Latin1Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(400.0), nsh_core::geometry::px(120.0));
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within(
            "text:verified=true ro=true locked=true dirty=false notice=true text=café résumé|line 2",
            Duration::from_secs(5),
        )
        .expect("Latin-1 markdown should open read-only with decoded text and block edits");
        drop(app);

        // Process-wide read-only lock prevents draft injection and quit/close flushes from clobbering.
        assert!(is_path_locked_read_only(&file));
        upsert_draft(
            &file,
            &SharedString::from("CLOBBER"),
            &SharedString::from("café résumé\nline 2"),
            None,
        );
        assert!(!has_unsaved_draft(&file));
        assert!(!save_draft_sync(&file));
        save_all_drafts_sync();
        assert_eq!(
            fs::read(&file).expect("read latin1 bytes after blocked saves"),
            raw_latin1,
            "original non-UTF-8 bytes must remain 100% identical"
        );

        unlock_path_read_only(&file);
        discard_draft(&file);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf16_le_bom_decodes_cleanly_as_read_only() {
        let expected = "# Résumé\n\nLine 2 with Ω\n";
        let mut utf16_le = vec![0xFF, 0xFE];
        for unit in expected.encode_utf16() {
            utf16_le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            decode_markdown_bytes(&utf16_le),
            DecodedMarkdown::ReadOnlyLegacy {
                text: expected.to_owned(),
                encoding: LegacyEncoding::Utf16Le,
            }
        );
        assert_eq!(
            probe_markdown_prefix(&utf16_le, false),
            ProbeEncoding::Legacy(LegacyEncoding::Utf16Le)
        );

        let mut utf16_be = vec![0xFE, 0xFF];
        for unit in expected.encode_utf16() {
            utf16_be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(
            decode_markdown_bytes(&utf16_be),
            DecodedMarkdown::ReadOnlyLegacy {
                text: expected.to_owned(),
                encoding: LegacyEncoding::Utf16Be,
            }
        );

        // Odd-length UTF-16 stream is rejected cleanly rather than panicking.
        assert_eq!(
            decode_markdown_bytes(&[0xFF, 0xFE, b'a']),
            DecodedMarkdown::BinaryOrUnreadable(BinaryReason::InvalidUtf16)
        );
        // Trailing split multi-byte UTF-8 sequence at the 8 KiB probe boundary stays valid UTF-8,
        // while an invalid continuation byte or trailing non-UTF-8 byte at EOF flags Windows-1252.
        assert_eq!(
            probe_markdown_prefix(b"hello \xE2\x82", false),
            ProbeEncoding::Utf8
        );
        assert_eq!(
            probe_markdown_prefix(b"caf\xe9 ", false),
            ProbeEncoding::Legacy(LegacyEncoding::Windows1252)
        );
        assert_eq!(
            probe_markdown_prefix(b"caf\xe9", true),
            ProbeEncoding::Legacy(LegacyEncoding::Windows1252)
        );
    }

    #[test]
    fn external_modification_triggers_conflict_and_preserves_disk_bytes() {
        let _guard = draft_test_lock();
        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf-md-conflict-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("notes.md");

        let original = "# Original\n\nInitial body.\n";
        fs::write(&path, original).expect("seed original");
        discard_draft(&path);
        unlock_path_read_only(&path);

        let loaded_ver = DiskVersion::from_bytes(&path, original.as_bytes());
        let local_edit = SharedString::from("# Original\n\nMy local edits.\n");
        let saved_buf = SharedString::from(original);
        upsert_draft(&path, &local_edit, &saved_buf, Some(loaded_ver.clone()));

        // Simulate an external editor modifying the file on disk before we save.
        let external_disk = b"# External Update\n\nWritten by another process on disk.\n";
        fs::write(&path, external_disk).expect("external write");

        // Checked save must detect the conflict and leave disk bytes untouched.
        assert!(matches!(
            write_markdown_checked(&path, &local_edit, Some(&loaded_ver), SaveMode::Checked),
            MarkdownSaveOutcome::Conflict
        ));
        assert_eq!(
            fs::read(&path).expect("disk after checked save"),
            external_disk
        );

        // Sync flush (close/quit) must also refuse to clobber disk and preserve the draft in a sibling file.
        assert!(!save_draft_sync(&path));
        assert_eq!(
            fs::read(&path).expect("disk after sync flush"),
            external_disk,
            "external disk bytes must be preserved on conflict"
        );
        let conflict_copy = dir.join("notes.conflict.md");
        assert_eq!(
            fs::read_to_string(&conflict_copy).expect("sibling conflict copy"),
            local_edit.as_str(),
            "local edits must be preserved in sibling conflict copy"
        );

        // Explicit ForceOverwrite ("Keep mine") writes the file and refreshes DiskVersion.
        let forced = "Keep mine final text\n";
        match write_markdown_checked(&path, forced, None, SaveMode::ForceOverwrite) {
            MarkdownSaveOutcome::Saved(refreshed) => {
                assert!(
                    refreshed
                        .is_unchanged_on_disk(&path)
                        .expect("refreshed version matches")
                );
                assert_eq!(fs::read_to_string(&path).expect("read forced"), forced);
            }
            other => panic!("expected Saved on ForceOverwrite, got {other:?}"),
        }

        discard_draft(&path);
        unlock_path_read_only(&path);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf8_bom_is_preserved_when_saving_markdown() {
        let _guard = draft_test_lock();
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-md-bom-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        // 1. File opened with a UTF-8 BOM preserves the BOM across edit + save and keeps DiskVersion aligned.
        let bom_path = dir.join("with-bom.md");
        let seeded = b"\xEF\xBB\xBF# Heading\n\nBody\n";
        fs::write(&bom_path, seeded).expect("seed bom file");
        let raw = fs::read(&bom_path).expect("read bom file");
        let loaded_ver = DiskVersion::from_bytes(&bom_path, &raw);
        let (decoded_text, has_bom) = match decode_markdown_bytes(&raw) {
            DecodedMarkdown::Utf8 { text, has_bom } => (text, has_bom),
            other => panic!("expected Utf8, got {other:?}"),
        };
        assert!(has_bom);
        assert_eq!(decoded_text, "# Heading\n\nBody\n");

        set_path_utf8_bom(&bom_path, has_bom);
        let edited = "# Heading\n\nUpdated body\n";
        let fresh_ver =
            match write_markdown_checked(&bom_path, edited, Some(&loaded_ver), SaveMode::Checked) {
                MarkdownSaveOutcome::Saved(v) => v,
                other => panic!("expected Saved, got {other:?}"),
            };
        assert_eq!(
            fs::read(&bom_path).expect("read saved bom file"),
            b"\xEF\xBB\xBF# Heading\n\nUpdated body\n"
        );
        assert!(
            fresh_ver
                .is_unchanged_on_disk(&bom_path)
                .expect("disk version check")
        );

        // 2. Subsequent draft flush also preserves the BOM.
        let saved_buf = SharedString::from(edited);
        let draft_buf = SharedString::from("# Heading\n\nDraft flush\n");
        upsert_draft(&bom_path, &draft_buf, &saved_buf, Some(fresh_ver));
        assert!(save_draft_sync(&bom_path));
        assert_eq!(
            fs::read(&bom_path).expect("read flushed bom file"),
            b"\xEF\xBB\xBF# Heading\n\nDraft flush\n"
        );

        // 3. A plain UTF-8 file without BOM does not gain one on save.
        let plain_path = dir.join("plain.md");
        fs::write(&plain_path, "# Plain\n").expect("seed plain file");
        set_path_utf8_bom(&plain_path, false);
        assert!(matches!(
            write_markdown_checked(
                &plain_path,
                "# Plain edited\n",
                None,
                SaveMode::ForceOverwrite
            ),
            MarkdownSaveOutcome::Saved(_)
        ));
        assert_eq!(
            fs::read(&plain_path).expect("read saved plain file"),
            b"# Plain edited\n"
        );

        set_path_utf8_bom(&bom_path, false);
        discard_draft(&bom_path);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_markdown_snippet_wraps_selection_and_provides_templates() {
        use MarkdownCommand as M;

        assert_eq!(
            format_markdown_snippet(M::FormatBold, "").as_deref(),
            Some("**bold text**")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatBold, "theorem").as_deref(),
            Some("**theorem**")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatItalic, "").as_deref(),
            Some("*italic text*")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatItalic, "emphasis").as_deref(),
            Some("*emphasis*")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatCode, "").as_deref(),
            Some("`code`")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatCode, "fn main()").as_deref(),
            Some("`fn main()`")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatMath, "").as_deref(),
            Some("$$x^2 + y^2$$")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatMath, "E = mc^2").as_deref(),
            Some("$$E = mc^2$$")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatLink, "").as_deref(),
            Some("[link text](https://)")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatLink, "EcclesiaPDF").as_deref(),
            Some("[EcclesiaPDF](https://)")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatHeading, "").as_deref(),
            Some("\n## Heading\n")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatHeading, "Overview").as_deref(),
            Some("\n## Overview\n")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatCodeBlock, "").as_deref(),
            Some("\n```\ncode\n```\n")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatCodeBlock, "let x = 1;").as_deref(),
            Some("\n```\nlet x = 1;\n```\n")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatList, "").as_deref(),
            Some("\n- item")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatList, "alpha\nbeta").as_deref(),
            Some("- alpha\n- beta")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatQuote, "").as_deref(),
            Some("\n> quote")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatQuote, "line 1\nline 2").as_deref(),
            Some("> line 1\n> line 2")
        );
        assert_eq!(
            format_markdown_snippet(M::FormatTable, "").as_deref(),
            Some("\n| Column 1 | Column 2 |\n| --- | --- |\n| Value 1 | Value 2 |\n")
        );

        for non_format in [
            M::ModeRead,
            M::ModeSplit,
            M::ModeEdit,
            M::DisplayWidth,
            M::Save,
            M::SaveAs,
            M::Reload,
            M::ExportPdf,
        ] {
            assert_eq!(format_markdown_snippet(non_format, "abc"), None);
        }
    }

    #[test]
    fn markdown_state_loads_real_file_even_when_tabs_mutate() {
        static TEST_MD_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf-md-headless-load-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("regression.md");
        fs::write(&file, "# Heading\n\nBody paragraph with $E = mc^2$.\n")
            .expect("seed markdown file");
        discard_draft(&file);

        *TEST_MD_PATH
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("test md path lock") = Some(file.clone());

        #[nsh_core::prelude::component]
        fn Probe() -> impl IntoElement {
            let path = TEST_MD_PATH
                .get()
                .expect("test md path initialized")
                .lock()
                .expect("test md path lock")
                .clone()
                .expect("test md path set");
            let live = crate::settings::Live::new();
            let recent = crate::recent::RecentState::new();
            let pages = crate::goto::PageState::new();
            let tabs = TabState::new(crate::tabs::Tabs::default(), pages, live, recent);
            let md = MarkdownState::new(tabs);
            tabs.open_at(path.clone(), 0);
            // Mutate tab dirty state immediately and again on the next frame while the off-thread
            // disk read is in flight to verify the load task is not cancelled by tab mutations.
            tabs.set_dirty_resolved(&path, true);
            let owner = Owner::current();
            let path_next = path.clone();
            owner.run(|| {
                spawn(async move {
                    next_frame().await;
                    tabs.set_dirty_resolved(&path_next, true);
                });
            });
            view().child(text(move || {
                let chunks = md.chunk_ranges.with(|c| c.len());
                let (lines, words) = md.stats();
                let loading = md.loading.get();
                format!("loaded chunks={chunks} stats={lines}/{words} loading={loading}")
            }))
        }

        let root = nsh_core::element::Root::of::<Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(400.0), nsh_core::geometry::px(120.0));
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within(
            "text:loaded chunks=1 stats=3/8 loading=false",
            Duration::from_secs(5),
        )
        .expect("markdown file should finish loading with non-empty chunks and stats (3, 8)");

        drop(app);
        discard_draft(&file);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_rows_groups_single_facing_book_and_grid_correctly() {
        assert_eq!(
            layout_rows(5, MarkdownLayout::Single),
            vec![vec![0], vec![1], vec![2], vec![3], vec![4]]
        );
        assert_eq!(
            layout_rows(5, MarkdownLayout::Facing),
            vec![vec![0, 1], vec![2, 3], vec![4]]
        );
        assert_eq!(
            layout_rows(5, MarkdownLayout::Book),
            vec![vec![0], vec![1, 2], vec![3, 4]]
        );
        assert_eq!(
            layout_rows(5, MarkdownLayout::Grid),
            vec![vec![0, 1, 2], vec![3, 4]]
        );
        assert!(layout_rows(0, MarkdownLayout::Facing).is_empty());
    }

    #[test]
    fn wide_markdown_tables_isolate_into_own_chunk_and_compute_proportional_tracks() {
        let md = concat!(
            "Intro paragraph before the table.\n\n",
            "| Form section | Paper 1 | Paper 2 |\n",
            "| --- | --- | --- |\n",
            "| Title | Code and data for a Jacobian-free global stability method | Code and data for Wall effect of a liquid thread in a light viscous fluid |\n",
            "| Licenses | MIT | MIT |\n\n",
            "Closing paragraph after the table.\n"
        );
        let chunks = split_markdown_for_reader(md, VIRTUAL_CHUNK_BYTES);
        assert_eq!(
            chunks.len(),
            3,
            "expected intro, isolated table, and outro: {chunks:?}"
        );
        assert!(!chunk_has_gfm_table(chunks[0]));
        assert!(chunk_has_gfm_table(chunks[1]));
        assert!(!chunk_has_gfm_table(chunks[2]));

        let tracks = markdown_table_grid_tracks(chunks[1]).expect("table tracks");
        assert_eq!(tracks.matches("minmax(0px,").count(), 3, "tracks={tracks}");

        // Ultra-wide 8-column table gets 96px floor so horizontal scrolling stays readable.
        let wide_8 = "| C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n| a | b | c | d | e | f | g | h |\n";
        let tracks_8 = markdown_table_grid_tracks(wide_8).expect("8-col tracks");
        assert_eq!(
            tracks_8.matches("minmax(96px,").count(),
            8,
            "tracks_8={tracks_8}"
        );
    }

    #[test]
    fn hyphenate_markdown_prose_hyphenates_words_and_preserves_code_math_and_urls() {
        let src = concat!(
            "# Internationalization Heading\n\n",
            "Automatic internationalization with `inline_internationalization` and $internationalization + x$ ",
            "plus [implementation](https://example.com/internationalization) and https://example.org/justification.\n\n",
            "```rust\n",
            "let internationalization = 1;\n",
            "```\n"
        );
        let out = hyphenate_markdown_prose(src);
        // Heading line left untouched.
        assert!(out.starts_with("# Internationalization Heading\n\n"));
        // Prose word gets soft hyphens and strips cleanly back to the original word.
        assert!(
            out.contains('\u{00AD}'),
            "expected soft hyphens in prose: {out:?}"
        );
        // Inline code, inline math, link destination, bare URL, and code fence left untouched.
        assert!(out.contains("`inline_internationalization`"));
        assert!(out.contains("$internationalization + x$"));
        assert!(out.contains("](https://example.com/internationalization)"));
        assert!(out.contains("https://example.org/justification"));
        assert!(out.contains("let internationalization = 1;"));
        assert_eq!(out.replace('\u{00AD}', ""), src);
    }

    #[test]
    fn parse_markdown_user_css_extracts_typography_colors_alignment_and_margins() {
        let css = r#"
            /* User reading sheet */
            @page { margin: 1in 20mm; }
            body {
                font-family: "Georgia", serif !important;
                font-size: 15pt;
                line-height: 1.65;
                color: #222;
                background-color: #faf6ed;
                text-align: justify;
                max-width: 720px;
            }
            code { font-family: 'Cascadia Code', monospace; }
            h1 { color: navy; }
            td, th { text-align: right; }
        "#;
        let parsed = parse_markdown_user_css(css);
        assert_eq!(parsed.body_font.as_deref(), Some("Georgia"));
        assert_eq!(parsed.mono_font.as_deref(), Some("Cascadia Code"));
        assert!((parsed.body_size_px.unwrap() - 20.0).abs() < 0.05);
        assert_eq!(parsed.line_height_multiple, Some(1.65));
        assert_eq!(parsed.text_color, Some([0x22, 0x22, 0x22]));
        assert_eq!(parsed.bg_color, Some([0xfa, 0xf6, 0xed]));
        assert_eq!(parsed.heading_color, Some([0x00, 0x00, 0x80]));
        assert_eq!(parsed.body_align, Some(CssTextAlign::Justify));
        assert_eq!(parsed.table_align, Some(CssTextAlign::Right));
        assert_eq!(parsed.max_width_px, Some(720.0));
        assert!((parsed.page_margins_pt.top_pt.unwrap() - 72.0).abs() < 0.05);
        assert!((parsed.page_margins_pt.bottom_pt.unwrap() - 72.0).abs() < 0.05);
        assert!((parsed.page_margins_pt.left_pt.unwrap() - 56.69).abs() < 0.1);
        assert!((parsed.page_margins_pt.right_pt.unwrap() - 56.69).abs() < 0.1);
    }

    #[test]
    fn markdown_surface_palette_passes_wcag_aa_across_all_23_app_themes_and_all_reading_themes() {
        use ecclesia_core::darkmode::{Palette, ReadingTheme};

        let hsla_to_rgb = |c: Hsla| -> [u8; 3] {
            let Rgba { r, g, b, .. } = c.to_rgb();
            [r, g, b].map(|ch| (ch.clamp(0.0, 1.0) * 255.0).round() as u8)
        };

        let mut failures = Vec::new();
        let mut checked = 0usize;

        for family in &crate::theme::FAMILIES {
            for contrast in [
                crate::theme::Contrast::Standard,
                crate::theme::Contrast::High,
            ] {
                let app_theme = crate::theme::theme_of(family, contrast);
                for (side, is_dark_side) in [("light", false), ("dark", true)] {
                    let pick = |c: AdaptiveColor| -> [u8; 3] {
                        hsla_to_rgb(if is_dark_side { c.dark } else { c.light })
                    };
                    let app_paper = pick(app_theme.background);
                    let app_ink = pick(app_theme.foreground);
                    let app_primary = pick(app_theme.primary);
                    let app_ring = pick(app_theme.ring);
                    let app_palette =
                        Reading::resolve_app_palette(app_paper, app_ink, app_primary, app_ring);

                    let cases: Vec<(&str, Palette)> = ReadingTheme::ALL
                        .into_iter()
                        .flat_map(|rt| match rt {
                            ReadingTheme::App => vec![("app", app_palette)],
                            ReadingTheme::Custom => vec![
                                (
                                    "custom_light",
                                    Palette::custom([0x1a, 0x1a, 0x1a], [0xfd, 0xfb, 0xf5]),
                                ),
                                (
                                    "custom_dark",
                                    Palette::custom([0xe6, 0xe6, 0xe6], [0x14, 0x18, 0x1e]),
                                ),
                            ],
                            other => vec![(other.id(), other.palette().expect("built-in palette"))],
                        })
                        .collect();

                    for (rt_name, pal) in cases {
                        let surface = MarkdownSurfacePalette::from_paper_ink(
                            pal.paper, pal.ink, pal.link, None,
                        );
                        checked += 1;
                        let tag = format!("{} {contrast:?} {side} + {rt_name}", family.id);

                        // Body, headings, muted markers, blockquotes, and links must pass AA on paper.
                        for (label, fg) in [
                            ("ink", surface.ink),
                            ("heading_ink", surface.heading_ink),
                            ("muted_ink", surface.muted_ink),
                            ("blockquote_ink", surface.blockquote_ink),
                            ("link", surface.link),
                            ("alert_note", surface.alert_note),
                            ("alert_tip", surface.alert_tip),
                            ("alert_important", surface.alert_important),
                            ("alert_warning", surface.alert_warning),
                            ("alert_caution", surface.alert_caution),
                        ] {
                            let ratio = wcag_contrast(fg, surface.paper);
                            if ratio < 4.5 {
                                failures.push(format!("{tag}: {label} on paper = {ratio:.2}:1"));
                            }
                        }

                        // Code blocks and table headers (`surface_muted`) must keep ink, muted_ink,
                        // links, and every cross-polarity syntax token AA readable.
                        for (label, fg) in [
                            ("ink", surface.ink),
                            ("muted_ink", surface.muted_ink),
                            ("link", surface.link),
                            ("syntax_comment", surface.syntax_comment),
                            ("syntax_string", surface.syntax_string),
                            ("syntax_number", surface.syntax_number),
                            ("syntax_keyword", surface.syntax_keyword),
                            ("syntax_type", surface.syntax_type),
                            ("syntax_function", surface.syntax_function),
                        ] {
                            let ratio = wcag_contrast(fg, surface.surface_muted);
                            if ratio < 4.5 {
                                failures.push(format!(
                                    "{tag}: {label} on surface_muted = {ratio:.2}:1"
                                ));
                            }
                        }

                        // Checked task box glyph must pass AA on link fill.
                        let on_link_ratio = wcag_contrast(surface.on_link, surface.link);
                        if on_link_ratio < 4.5 {
                            failures.push(format!("{tag}: on_link on link = {on_link_ratio:.2}:1"));
                        }

                        // Elevated surfaces must visibly separate from paper (including OLED black).
                        if surface.surface_muted == surface.paper {
                            failures.push(format!("{tag}: surface_muted equals paper"));
                        }
                        if surface.code_pill_bg == surface.paper {
                            failures.push(format!("{tag}: code_pill_bg equals paper"));
                        }
                        if surface.border == surface.paper {
                            failures.push(format!("{tag}: border equals paper"));
                        }
                    }
                }
            }
        }

        assert!(checked >= 900, "expected >= 900 theme pairs, got {checked}");
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn tokenize_code_for_highlight_emits_ordered_valid_ranges() {
        let rust_src =
            "// comment\npub fn demo(x: usize) -> Vec<String> {\n    let s = \"hi\";\n    42\n}\n";
        let tokens = tokenize_code_for_highlight(rust_src, Some("rust"));
        assert!(!tokens.is_empty());
        let mut prev_end = 0usize;
        for (range, _kind) in &tokens {
            assert!(range.start >= prev_end, "overlapping range: {range:?}");
            assert!(range.end > range.start);
            assert!(rust_src.is_char_boundary(range.start));
            assert!(rust_src.is_char_boundary(range.end));
            prev_end = range.end;
        }
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::Comment));
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::Keyword));
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::StringLit));
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::Number));
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::TypeName));
        assert!(tokens.iter().any(|(_, k)| *k == CodeTokenKind::Function));

        // Plaintext fences stay unstyled.
        assert!(tokenize_code_for_highlight("hello 123", Some("text")).is_empty());
        assert!(tokenize_code_for_highlight("hello 123", None).is_empty());
    }

    #[test]
    fn scroll_metrics_stepped_clamps_within_document_bounds() {
        let m = ScrollMetrics {
            offset: 100.0,
            content: 1000.0,
            viewport: 400.0,
        };
        assert!((m.max_offset() - 600.0).abs() < 1e-3);
        assert!((m.stepped(72.0) - 172.0).abs() < 1e-3);
        assert!((m.stepped(-250.0) - 0.0).abs() < 1e-3);
        assert!((m.stepped(900.0) - 600.0).abs() < 1e-3);
    }

    #[test]
    fn markdown_min_content_width_expands_on_zoom_and_multicolumn() {
        assert_eq!(
            markdown_min_content_width(MarkdownLayout::Single, 14.0, None),
            0.0
        );
        assert!(markdown_min_content_width(MarkdownLayout::Single, 22.0, None) > 1000.0);
        assert!(markdown_min_content_width(MarkdownLayout::Facing, 14.0, None) >= 960.0);
        assert!(markdown_min_content_width(MarkdownLayout::Book, 14.0, None) >= 960.0);
        assert!(markdown_min_content_width(MarkdownLayout::Grid, 14.0, None) >= 1180.0);
        assert_eq!(
            markdown_min_content_width(MarkdownLayout::Single, 14.0, Some(1200.0)),
            1200.0
        );
    }

    #[test]
    fn streaming_scan_matches_in_memory_ranges_and_disk_backing_reads_on_demand() {
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-md-stream-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("sample.md");

        let mut md = String::from("\u{feff}# Title\n\n");
        for i in 0..80 {
            md.push_str(&format!(
                "## Entry {i}\n\nParagraph text with multiple words and **bold** terms for section {i}.\n\n"
            ));
        }
        md.push_str("| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n\nFinal line.\n");
        fs::write(&path, &md).expect("write sample md");

        let in_mem = split_markdown_ranges(&md, 1024);
        let scanned = scan_markdown_file_streaming(&path, 1024).expect("streaming scan");
        assert_eq!(scanned.file_len, md.len() as u64);
        assert_eq!(scanned.ranges, in_mem);
        assert_eq!(
            scanned.stats,
            compute_stats(md.strip_prefix('\u{feff}').unwrap())
        );

        let disk = DiskBackedMarkdown::new(path.clone(), scanned.file_len);
        let backing = MarkdownBacking::DiskBacked(Arc::new(disk));
        let first = backing
            .prepare_chunk(scanned.ranges[0].clone(), true)
            .expect("first chunk");
        assert!(first.contains("# Title"));
        let last = backing
            .prepare_chunk(scanned.ranges.last().unwrap().clone(), false)
            .expect("last chunk");
        assert!(last.contains("Final line."));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn o1_layout_row_helpers_match_layout_rows() {
        for count in [0, 1, 2, 3, 4, 5, 6, 7, 12] {
            for layout in [
                MarkdownLayout::Single,
                MarkdownLayout::Facing,
                MarkdownLayout::Book,
                MarkdownLayout::Grid,
            ] {
                let expected = layout_rows(count, layout);
                assert_eq!(layout_row_count(count, layout), expected.len());
                for (row_idx, expected_cols) in expected.iter().enumerate() {
                    let got: Vec<usize> = (0..3)
                        .filter_map(|slot| layout_row_chunk(count, layout, row_idx, slot))
                        .collect();
                    assert_eq!(&got, expected_cols);
                }
            }
        }
    }

    #[test]
    #[ignore = "local benchmark: set ECCLESIA_MD_BENCH_PATH to a large .md corpus file"]
    fn bench_native_markdown_open_on_corpus_file() {
        let Some(raw_path) = std::env::var_os("ECCLESIA_MD_BENCH_PATH") else {
            return;
        };
        let path = PathBuf::from(raw_path);
        if !path.exists() {
            return;
        }
        let file_len = fs::metadata(&path).expect("stat").len();
        let t0 = std::time::Instant::now();
        // Stage 1: instant 256 KB prefix scan + first 4 hyphenated/parsed visible rows.
        let prefix = scan_markdown_file_streaming_bounded(
            &path,
            VIRTUAL_CHUNK_BYTES,
            Some(STREAMING_PREFIX_BYTES),
            None,
        )
        .expect("stage-1 prefix scan");
        let t_prefix = t0.elapsed();
        let backing =
            MarkdownBacking::DiskBacked(Arc::new(DiskBackedMarkdown::new(path.clone(), file_len)));
        let parser = nsh_base::text_view::Parser::new();
        let mut parsed_blocks = 0usize;
        for range in prefix.ranges.iter().take(4) {
            let prepared = backing
                .prepare_chunk(range.clone(), true)
                .expect("prepare visible chunk");
            let doc = parser.markdown(&prepared);
            parsed_blocks += doc.blocks.len();
        }
        let t_first_screen = t0.elapsed();

        // Stage 2: full raw-byte streaming scan of the entire file.
        let t_full_start = std::time::Instant::now();
        let scanned =
            scan_markdown_file_streaming(&path, VIRTUAL_CHUNK_BYTES).expect("streaming scan");
        let t_full = t_full_start.elapsed();

        // Random seeks across 0%, 25%, 50%, 75%, 100% of the file with hyphenation + math parse.
        let t_seek_start = std::time::Instant::now();
        let n = scanned.ranges.len();
        let mut seek_blocks = 0usize;
        for idx in [0, n / 4, n / 2, (n * 3) / 4, n.saturating_sub(1)] {
            if let Some(range) = scanned.ranges.get(idx) {
                let prepared = backing
                    .prepare_chunk(range.clone(), true)
                    .expect("prepare random-seek chunk");
                seek_blocks += parser.markdown(&prepared).blocks.len();
            }
        }
        let t_seeks = t_seek_start.elapsed();

        // Also benchmark Home cover thumbnail generation on this huge file!
        let cover_out = std::env::temp_dir().join(format!(
            "ecclesia-md-stress-cover-{}.png",
            std::process::id()
        ));
        let t_cover_start = std::time::Instant::now();
        let cover_path = ecclesia_core::thumbnail::render_markdown_cover(
            ecclesia_core::shared::pool(),
            path.clone(),
            530,
            750,
            false,
            cover_out.clone(),
        )
        .wait()
        .expect("cover job")
        .expect("cover png written");
        let t_cover = t_cover_start.elapsed();
        let cover_bytes = fs::read(&cover_path).expect("read cover png").len();
        let _ = fs::remove_file(&cover_path);

        eprintln!(
            "[streaming markdown bench] bytes={} ({:.1} MB) stage1_chunks={} stage1_scan={:.2}ms first_4_screen={:.2}ms (blocks={}) | full_chunks={} lines={} words={} full_scan={:.2}ms | 5_random_seeks={:.2}ms (blocks={}) | home_cover={:.2}ms ({} B)",
            scanned.file_len,
            scanned.file_len as f64 / (1024.0 * 1024.0),
            prefix.ranges.len(),
            t_prefix.as_secs_f64() * 1000.0,
            t_first_screen.as_secs_f64() * 1000.0,
            parsed_blocks,
            scanned.ranges.len(),
            scanned.stats.0,
            scanned.stats.1,
            t_full.as_secs_f64() * 1000.0,
            t_seeks.as_secs_f64() * 1000.0,
            seek_blocks,
            t_cover.as_secs_f64() * 1000.0,
            cover_bytes,
        );
        assert!(!prefix.ranges.is_empty());
        assert!(!scanned.ranges.is_empty());
        assert!(parsed_blocks > 0);
        assert!(seek_blocks > 0);
        assert!(cover_bytes > 100);
    }

    #[test]
    fn split_highlighted_lines_slices_multiline_tokens_and_crlf_cleanly() {
        let empty = split_highlighted_lines("", &[]);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].number, 1);
        assert_eq!(empty[0].text, "");
        assert!(empty[0].spans.is_empty());

        let src = "/* line 1\r\nline 2 */\r\nlet x = 42;\r\n";
        let comment_end = src.find("*/").expect("comment end") + 2;
        let let_start = src.find("let").expect("let start");
        let num_start = src.find("42").expect("num start");
        let spans = vec![
            (0..comment_end, PygmentsToken::Comment),
            (let_start..(let_start + 3), PygmentsToken::Keyword),
            (num_start..(num_start + 2), PygmentsToken::Number),
        ];

        let lines = split_highlighted_lines(src, &spans);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].number, 1);
        assert_eq!(lines[0].text, "/* line 1");
        assert_eq!(lines[0].spans, vec![(0..9, PygmentsToken::Comment)]);

        assert_eq!(lines[1].number, 2);
        assert_eq!(lines[1].text, "line 2 */");
        assert_eq!(lines[1].spans, vec![(0..9, PygmentsToken::Comment)]);

        assert_eq!(lines[2].number, 3);
        assert_eq!(lines[2].text, "let x = 42;");
        assert_eq!(
            lines[2].spans,
            vec![
                (0..3, PygmentsToken::Keyword),
                (8..10, PygmentsToken::Number),
            ]
        );
    }

    #[test]
    fn ecclesia_table_plugin_extracts_raw_markdown_cells_and_alignments() {
        let md = concat!(
            "Intro paragraph.\n\n",
            "| Name | **Score** | Notes |\n",
            "| :--- | ---: | :---: |\n",
            "| Alpha | `98` | Good |\n",
            "| Beta | 75 | Needs *review* |\n",
        );
        let doc = nsh_base::text_view::Parser::new()
            .plugin(EcclesiaTablePlugin)
            .markdown(md);
        let custom = doc
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::Custom(node) if node.name == ECCLESIA_TABLE_NODE => Some(node),
                _ => None,
            })
            .expect("table converted to ecclesia_table custom node");

        assert!(custom.text.contains("| Name | **Score** | Notes |"));
        let json = custom
            .attributes
            .get(ECCLESIA_TABLE_JSON_ATTR)
            .expect("table_json attribute");
        let extracted = ExtractedTableData::from_json_str(json).expect("valid table json");
        assert_eq!(extracted.headers, vec!["Name", "Score", "Notes"]);
        assert_eq!(
            extracted.rows,
            vec![
                vec!["Alpha", "98", "Good"],
                vec!["Beta", "75", "Needs review"],
            ]
        );
        assert_eq!(
            extracted.aligns,
            vec![
                Some(TableAlign::Left),
                Some(TableAlign::Right),
                Some(TableAlign::Center),
            ]
        );

        let csv = format_markdown_table(
            &extracted.headers,
            &extracted.rows,
            &extracted.aligns,
            TableCopyFormat::Csv,
        );
        assert_eq!(csv, "Name,Score,Notes\nAlpha,98,Good\nBeta,75,Needs review");

        let tsv = format_markdown_table(
            &extracted.headers,
            &extracted.rows,
            &extracted.aligns,
            TableCopyFormat::Tsv,
        );
        assert_eq!(
            tsv,
            "Name\tScore\tNotes\nAlpha\t98\tGood\nBeta\t75\tNeeds review"
        );
    }

    #[test]
    fn markdown_table_unwrapped_styles_expands_column_floors() {
        let tbl = concat!(
            "| Short | Very long documentation column header |\n",
            "| --- | --- |\n",
            "| a | /usr/local/share/ecclesiapdf/very/long/path/without/spaces |\n",
        );
        let (tracks, total) = markdown_table_unwrapped_tracks(tbl).expect("unwrapped tracks");
        assert_eq!(tracks.matches("minmax(").count(), 2, "tracks={tracks}");
        assert!(total >= 500.0, "expected wide total min width, got {total}");

        let styles = markdown_table_unwrapped_styles(tbl);
        assert!(styles.table_grid.is_some());
        assert!(styles.table.is_some());
    }

    #[test]
    fn parse_width_percent_input_handles_auto_percent_clamping_and_invalid() {
        assert_eq!(parse_width_percent_input(""), Some(None));
        assert_eq!(parse_width_percent_input("  auto  "), Some(None));
        assert_eq!(parse_width_percent_input("80"), Some(Some(80.0)));
        assert_eq!(parse_width_percent_input(" 85% "), Some(Some(85.0)));
        assert_eq!(parse_width_percent_input("10"), Some(Some(30.0)));
        assert_eq!(parse_width_percent_input("150%"), Some(Some(100.0)));
        assert_eq!(parse_width_percent_input("abc"), None);
    }

    #[test]
    fn scaled_mono_font_px_tracks_context_and_mono_to_body_ratio() {
        // Explicit ratio: 12 pt mono on 15 pt body -> 0.80x across every heading/table/small size.
        let body = 20.0_f32;
        let mono = 16.0_f32;
        let h1 = heading_font_px(body, 1); // 36.0
        let h2 = heading_font_px(body, 2); // 26.6
        let tbl = table_body_font_px(body);
        assert!((scaled_mono_font_px(h1, body, mono) - 28.8).abs() < 0.01);
        assert!((scaled_mono_font_px(h2, body, mono) - (h2 * 0.8)).abs() < 0.01);
        assert!((scaled_mono_font_px(tbl, body, mono) - (tbl * 0.8)).abs() < 0.01);

        // Default ratio (0.95x) scales proportionally inside H1.
        let default_mono = body * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE;
        assert!((scaled_mono_font_px(h1, body, default_mono) - (h1 * 0.95)).abs() < 0.01);

        // Extreme ratios stay clamped cleanly within [0.4, 2.5] and floor at 6 px.
        assert!((scaled_mono_font_px(10.0, 20.0, 2.0) - 6.0).abs() < 0.01);
    }

    #[test]
    fn ecclesia_scaled_code_plugin_rewrites_heading_inline_code_and_preserves_anchor() {
        let md = concat!(
            "# Clean-Room `MIT` Engine (`bt23`) & `OSIS`\n\n",
            "## Archive (`Upload`)\n\n",
            "Regular paragraph with `body_code` stays native.\n",
        );
        let doc = nsh_base::text_view::Parser::new()
            .plugin(EcclesiaScaledCodePlugin)
            .markdown(md);

        let Block::Heading {
            level,
            content,
            anchor,
            ..
        } = &doc.blocks[0]
        else {
            panic!("expected H1 heading block");
        };
        assert_eq!(*level, 1);
        assert_eq!(anchor.as_deref(), Some("clean-room-mit-engine-bt23--osis"));
        let h1_codes: Vec<(&str, &str)> = content
            .iter()
            .filter_map(|i| match i {
                Inline::Custom(n) if n.name == ECCLESIA_SCALED_CODE_NODE => Some((
                    n.text.as_str(),
                    n.attributes
                        .get(ECCLESIA_SCALED_CODE_CTX_ATTR)
                        .map_or("", String::as_str),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            h1_codes,
            vec![("MIT", "h1"), ("bt23", "h1"), ("OSIS", "h1")]
        );

        let Block::Heading {
            level: h2_level,
            content: h2_content,
            ..
        } = &doc.blocks[1]
        else {
            panic!("expected H2 heading block");
        };
        assert_eq!(*h2_level, 2);
        assert!(h2_content.iter().any(|i| matches!(
            i,
            Inline::Custom(n)
                if n.name == ECCLESIA_SCALED_CODE_NODE
                    && n.text == "Upload"
                    && n.attributes.get(ECCLESIA_SCALED_CODE_CTX_ATTR).map(String::as_str) == Some("h2")
        )));

        // Normal body paragraphs keep native `Inline::Code` untouched.
        let Block::Paragraph {
            content: p_content, ..
        } = &doc.blocks[2]
        else {
            panic!("expected body paragraph");
        };
        assert!(
            p_content
                .iter()
                .any(|i| matches!(i, Inline::Code { code } if code == "body_code"))
        );
    }
}
