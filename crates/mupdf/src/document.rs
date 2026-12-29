//! Open documents.

use core::ptr::{self, NonNull};
use std::ffi::CString;
use std::path::Path;

use ecclesia_mupdf_sys::{
    ex_count_pages, ex_doc_authenticate_password, ex_doc_needs_password, ex_drop_document,
    ex_has_page_labels, ex_hyphenate_word, ex_is_reflowable, ex_load_page, ex_open_document,
    ex_open_document_from_bytes, ex_open_pdf, ex_page_box, ex_page_label,
    ex_pdf_document_properties, ex_reads_right_to_left, ex_reflow, ex_style_document, fz_document,
    fz_rect,
};

use crate::buffer;
use crate::context::{check, drop_with_context, with_context};
use crate::error::{MuError, Result};
use crate::geometry::{PageBox, PageRect};
use crate::outline::{self, OutlineItem};
use crate::page::Page;

/// The pages a reflowable document's text is laid out on (R.28): their size and the text's size, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reflow {
    /// The page's width.
    pub width: f32,
    /// The page's height.
    pub height: f32,
    /// The body text's size (the em).
    pub font_size: f32,
}

/// Custom styling applied to a reflowable document (EPUB, FB2, MOBI, HTML, Markdown).
#[derive(Debug, Clone)]
pub struct ReflowStyle {
    /// Whether to apply the document's own CSS stylesheets (`true` by default).
    pub use_document_css: bool,
    /// Optional installed system font family chosen for reflowable/Markdown prose and page numbers.
    pub font_family: Option<String>,
    /// Optional user CSS rules (synthesized font-family rule and/or custom `.css` stylesheet contents).
    pub user_css: Option<String>,
    /// When `true` and a Markdown document contains a wide table, render its A4 PDF in landscape
    /// (`841.89 × 595.28 pt`) instead of portrait (`false` by default).
    pub markdown_landscape_wide_tables: bool,
    /// Optional installed system font family used for Markdown LaTeX math equations (`None` uses
    /// the default built-in serif math typography).
    pub markdown_math_font_family: Option<String>,
    /// Optional font size in points used for Markdown LaTeX math equations (`None` matches the
    /// Markdown body font size at `1.0x`).
    pub markdown_math_font_size_pt: Option<f32>,
}

fn opt_f32_bits(value: Option<f32>) -> Option<u32> {
    value.filter(|v| v.is_finite()).map(|v| {
        if v == 0.0 {
            0.0_f32.to_bits()
        } else {
            v.to_bits()
        }
    })
}

impl PartialEq for ReflowStyle {
    fn eq(&self, other: &Self) -> bool {
        self.use_document_css == other.use_document_css
            && self.font_family == other.font_family
            && self.user_css == other.user_css
            && self.markdown_landscape_wide_tables == other.markdown_landscape_wide_tables
            && self.markdown_math_font_family == other.markdown_math_font_family
            && opt_f32_bits(self.markdown_math_font_size_pt)
                == opt_f32_bits(other.markdown_math_font_size_pt)
    }
}

impl Eq for ReflowStyle {}

impl std::hash::Hash for ReflowStyle {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.use_document_css.hash(state);
        self.font_family.hash(state);
        self.user_css.hash(state);
        self.markdown_landscape_wide_tables.hash(state);
        self.markdown_math_font_family.hash(state);
        opt_f32_bits(self.markdown_math_font_size_pt).hash(state);
    }
}

impl Default for ReflowStyle {
    fn default() -> Self {
        Self {
            use_document_css: true,
            font_family: None,
            user_css: None,
            markdown_landscape_wide_tables: false,
            markdown_math_font_family: None,
            markdown_math_font_size_pt: None,
        }
    }
}

/// Builds a combined user CSS string from an optional system font family name and an optional custom CSS
/// stylesheet. Returns `None` when both inputs are empty.
///
/// The synthesized font rule targets prose elements (`body`, `p`, `li`, `div`, `td`, `th`, `blockquote`,
/// headings) so inline/fenced code blocks in Markdown and HTML keep monospace formatting unless overridden
/// by `custom_css`.
pub fn build_reflow_css(font_family: Option<&str>, custom_css: Option<&str>) -> Option<String> {
    build_reflow_css_with_mono(font_family, None, custom_css)
}

/// Builds a combined user CSS string from an optional prose system font family, an optional monospace/code
/// system font family, and an optional custom CSS stylesheet. Returns `None` when all inputs are empty.
pub fn build_reflow_css_with_mono(
    font_family: Option<&str>,
    mono_font_family: Option<&str>,
    custom_css: Option<&str>,
) -> Option<String> {
    let font = font_family.map(str::trim).filter(|s| !s.is_empty());
    let mono = mono_font_family.map(str::trim).filter(|s| !s.is_empty());
    let custom = custom_css.map(str::trim).filter(|s| !s.is_empty());
    if font.is_none() && mono.is_none() && custom.is_none() {
        return None;
    }
    let mut out = String::new();
    if let Some(family) = font {
        let escaped = family.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str(
            "body, p, li, div, td, th, blockquote, h1, h2, h3, h4, h5, h6 { font-family: \"",
        );
        out.push_str(&escaped);
        out.push_str("\", serif !important; }\n");
    }
    if let Some(family) = mono {
        let escaped = family.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str("code, pre, pre code, tt, kbd, samp { font-family: \"");
        out.push_str(&escaped);
        out.push_str("\", monospace !important; }\n");
    }
    if let Some(css) = custom {
        out.push_str(css);
        out.push('\n');
    }
    Some(out)
}

/// Metadata about one font referenced by a PDF document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfFontInfo {
    /// Raw PDF `/BaseFont` (or `/Name`) string, including any 6-uppercase-letter subset prefix (`ABCDEF+`).
    pub name: String,
    /// Font subtype (for example `TrueType`, `Type1`, `Type3`, `Type0`, `CIDFontType0`, or `CIDFontType2`).
    pub subtype: String,
    /// Font encoding name (for example `Identity-H`, `WinAnsiEncoding`, `Custom`, or empty when omitted).
    pub encoding: String,
    /// Whether the font descriptor includes embedded font program bytes (`/FontFile`, `/FontFile2`, or `/FontFile3`).
    pub embedded: bool,
    /// Whether the font name starts with a 6-uppercase-letter subset prefix followed by `+`.
    pub subset: bool,
    /// ISO 32000 `/FontDescriptor /Flags` bitmask (bit 0 = FixedPitch, bit 1 = Serif, bit 2 = Symbolic).
    pub flags: u32,
}

/// Comprehensive PDF document properties read directly from an already-open [`Document`].
#[derive(Debug, Clone, PartialEq)]
pub struct PdfDocumentProperties {
    /// PDF specification version (for example `"1.7"` or `"2.0"`), if available.
    pub pdf_version: Option<String>,
    /// Whether the PDF was linearized (Fast Web View).
    pub linearized: bool,
    /// Whether the PDF is a Tagged PDF (`/MarkInfo /Marked true` or `/StructTreeRoot` present).
    pub tagged: bool,
    /// Explicit `/ViewerPreferences /Direction` (`"L2R"` or `"R2L"`), if declared by the PDF.
    pub direction: Option<String>,
    /// Encryption method label (e.g. `"None"`, `"AES-256"`, `"AES-128"`, `"RC4-128"`).
    pub encryption: Option<String>,
    /// First page crop box size `(width_pt, height_pt)` in points, if the document has at least one page.
    pub page_size_pt: Option<(f32, f32)>,
    /// Whether printing is permitted.
    pub can_print: bool,
    /// Whether copying text and graphics is permitted.
    pub can_copy: bool,
    /// Whether adding or modifying annotations is permitted.
    pub can_annotate: bool,
    /// Whether modifying the document is permitted.
    pub can_modify: bool,
    /// Key-value entries from the PDF trailer `/Info` dictionary.
    pub info: Vec<(String, String)>,
    /// Deduplicated, alphabetically sorted fonts referenced across the PDF's pages and Form XObjects.
    pub fonts: Vec<PdfFontInfo>,
}

/// An open document of any format MuPDF reads (PDF, XPS, EPUB, CBZ, images, OFD, ...).
///
/// `Send` but not `Sync`: use it from one thread at a time, behind a `Mutex` when shared. Its pages borrow it, so a
/// document can't move to another thread while one of its pages is loaded.
#[derive(Debug)]
pub struct Document {
    raw: NonNull<fz_document>,
    authenticated: bool,
}

// SAFETY: an fz_document may be used from any thread, one at a time, with that thread's context of the same family.
// `Document` is not `Sync`, and the `Page`s that use it borrow it and are not `Send`, so only one thread uses it at
// once.
unsafe impl Send for Document {}

impl Document {
    /// Opens the document at `path`.
    ///
    /// # Errors
    ///
    /// The path isn't valid UTF-8 or contains a NUL, or MuPDF can't open the file (missing, unreadable, damaged, or
    /// a format it doesn't read).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = c_path(path.as_ref())?;
        let mut raw = ptr::null_mut();
        with_context(|ctx| {
            // SAFETY: `ctx` is this thread's context; `path` is NUL-terminated UTF-8, as the shim expects.
            check(|err| unsafe { ex_open_document(ctx, path.as_ptr(), &mut raw, err) })
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("ex_open_document succeeded with a document"),
            authenticated: false,
        })
    }

    /// Opens the PDF at `path` to read and edit (K.15). The file may be replaced while it is open, as a save does,
    /// and the document goes on reading the bytes it opened.
    ///
    /// # Errors
    ///
    /// The path isn't valid UTF-8 or contains a NUL, or MuPDF can't open the file as a PDF.
    pub fn open_pdf(path: impl AsRef<Path>) -> Result<Self> {
        let path = c_path(path.as_ref())?;
        let mut raw = ptr::null_mut();
        with_context(|ctx| {
            // SAFETY: `ctx` is this thread's context; `path` is NUL-terminated UTF-8, as the shim expects.
            check(|err| unsafe { ex_open_pdf(ctx, path.as_ptr(), &mut raw, err) })
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("ex_open_pdf succeeded with a document"),
            authenticated: false,
        })
    }

    /// The MuPDF document, for this crate's other modules.
    /// Takes ownership of a document the shim made.
    pub(crate) fn from_raw(raw: NonNull<fz_document>) -> Self {
        Self {
            raw,
            authenticated: false,
        }
    }

    pub(crate) fn raw(&self) -> NonNull<fz_document> {
        self.raw
    }

    /// Opens a document held in memory; the bytes are copied. `magic` names the format: a file name such as
    /// `"book.epub"`, or a MIME type such as `"application/pdf"`.
    ///
    /// # Errors
    ///
    /// `magic` contains a NUL, or MuPDF can't open the bytes (damaged, or a format it doesn't read).
    pub fn from_bytes(bytes: &[u8], magic: &str) -> Result<Self> {
        let magic = CString::new(magic)
            .map_err(|_| MuError::argument("the format name contains a NUL character"))?;
        let mut raw = ptr::null_mut();
        with_context(|ctx| {
            // SAFETY: `bytes` is valid for its length and copied by the shim; `magic` is NUL-terminated.
            check(|err| unsafe {
                ex_open_document_from_bytes(
                    ctx,
                    magic.as_ptr(),
                    bytes.as_ptr(),
                    bytes.len(),
                    &mut raw,
                    err,
                )
            })
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("ex_open_document_from_bytes succeeded with a document"),
            authenticated: false,
        })
    }

    /// Reports whether the document is encrypted and requires a non-empty password before its
    /// pages can be read.
    ///
    /// Returns `false` once [`Document::authenticate_password`] has succeeded so querying the lock
    /// state never clears MuPDF's authenticated decryption key.
    #[must_use]
    pub fn needs_password(&self) -> bool {
        if self.authenticated {
            return false;
        }
        let mut needed = 0;
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only (it is not `Sync`).
            check(|err| unsafe { ex_doc_needs_password(ctx, self.raw.as_ptr(), &mut needed, err) })
        })
        .is_ok_and(|()| needed != 0)
    }

    /// Attempts to unlock the document with `password`.
    ///
    /// Returns `true` when authentication succeeds (or when no password is required) and `false`
    /// when `password` is rejected or contains an interior NUL byte.
    #[must_use]
    pub fn authenticate_password(&mut self, password: &str) -> bool {
        let Ok(password) = CString::new(password) else {
            return false;
        };
        let mut auth = 0;
        let ok = with_context(|ctx| {
            // SAFETY: the document is live and exclusively borrowed (`&mut self`); `password` is NUL-terminated.
            check(|err| unsafe {
                ex_doc_authenticate_password(
                    ctx,
                    self.raw.as_ptr(),
                    password.as_ptr(),
                    &mut auth,
                    err,
                )
            })
        })
        .is_ok_and(|()| auth != 0);
        self.authenticated = ok;
        ok
    }

    /// The number of pages.
    ///
    /// # Errors
    ///
    /// MuPDF can't lay out or parse the document far enough to count them.
    pub fn page_count(&self) -> Result<usize> {
        let mut count = 0;
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only (it is not `Sync`).
            check(|err| unsafe { ex_count_pages(ctx, self.raw.as_ptr(), &mut count, err) })
        })?;
        Ok(usize::try_from(count).expect("MuPDF never reports a negative page count"))
    }

    /// Page `index`'s `page_box` in points, with the page's own rotation applied: for the crop box, what
    /// [`Page::bounds`] reports. A PDF page is read from the page tree without being loaded, so laying out a long
    /// document is quick; other formats load the page.
    ///
    /// # Errors
    ///
    /// The index is past the last page, or MuPDF can't read the page.
    pub fn page_box(&self, index: usize, page_box: PageBox) -> Result<PageRect> {
        let number =
            i32::try_from(index).map_err(|_| MuError::argument("page index out of range"))?;
        let mut rect = fz_rect::default();
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only.
            check(|err| unsafe {
                ex_page_box(
                    ctx,
                    self.raw.as_ptr(),
                    number,
                    page_box.raw(),
                    &mut rect,
                    err,
                )
            })
        })?;
        Ok(rect.into())
    }

    /// Whether the document lays its text out to a page size of the reader's choosing (EPUB, FB2, MOBI, HTML,
    /// Markdown): see [`Document::reflow`].
    ///
    /// # Errors
    ///
    /// MuPDF can't read the document.
    pub fn is_reflowable(&self) -> Result<bool> {
        let mut reflowable = 0;
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only.
            check(|err| unsafe { ex_is_reflowable(ctx, self.raw.as_ptr(), &mut reflowable, err) })
        })?;
        Ok(reflowable != 0)
    }

    /// Applies `style` (whether to honour document CSS and optional user CSS rules) to a reflowable document.
    /// Call [`Document::reflow`] afterwards to lay the document out with the new style.
    ///
    /// # Errors
    ///
    /// `style.user_css` contains a NUL byte, or MuPDF rejects the stylesheet.
    pub fn set_reflow_style(&mut self, style: &ReflowStyle) -> Result<()> {
        let css = match style.user_css.as_deref().filter(|s| !s.is_empty()) {
            Some(text) => Some(
                CString::new(text)
                    .map_err(|_| MuError::argument("user CSS contains a NUL character"))?,
            ),
            None => None,
        };
        let css_ptr = css.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let use_doc = i32::from(style.use_document_css);
        with_context(|ctx| {
            // SAFETY: the document is live, used by this thread only (`&mut self`), and `css_ptr` is NULL or NUL-terminated.
            check(|err| unsafe { ex_style_document(ctx, self.raw.as_ptr(), use_doc, css_ptr, err) })
        })
    }

    /// Lays a reflowable document out on `reflow`'s pages. With `keep`, returns the page that now starts with the
    /// text page `keep` started with (or the page holding it), so the reader stays where they were. A document that
    /// isn't reflowable keeps its pages. `&mut self`: no page of the document may be loaded meanwhile, as the layout
    /// replaces them.
    ///
    /// # Errors
    ///
    /// A size isn't positive, `keep` is out of range, or MuPDF can't lay the document out.
    pub fn reflow(&mut self, reflow: Reflow, keep: Option<usize>) -> Result<Option<usize>> {
        let Reflow {
            width,
            height,
            font_size,
        } = reflow;
        if !(width > 0.0 && height > 0.0 && font_size > 0.0) {
            return Err(MuError::argument("a reflow size isn't positive"));
        }
        let keep = match keep {
            Some(page) => {
                i32::try_from(page).map_err(|_| MuError::argument("page index out of range"))?
            }
            None => -1,
        };
        let mut page = -1;
        with_context(|ctx| {
            // SAFETY: the document is live, used by this thread only, and has no page loaded (`&mut self`).
            check(|err| unsafe {
                ex_reflow(
                    ctx,
                    self.raw.as_ptr(),
                    width,
                    height,
                    font_size,
                    keep,
                    &mut page,
                    err,
                )
            })
        })?;
        Ok(usize::try_from(page).ok())
    }

    /// Whether the document asks to be read right to left (a PDF's `/ViewerPreferences /Direction /R2L`).
    ///
    /// # Errors
    ///
    /// MuPDF can't read the document's catalog.
    pub fn reads_right_to_left(&self) -> Result<bool> {
        let mut rtl = 0;
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only.
            check(|err| unsafe { ex_reads_right_to_left(ctx, self.raw.as_ptr(), &mut rtl, err) })
        })?;
        Ok(rtl != 0)
    }

    /// Every page's label ("i", "ii", "1", "A-3"), read without loading the pages; `None` when the document has no
    /// labels of its own and the pages go by their numbers.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the labels.
    pub fn page_labels(&self) -> Result<Option<Vec<String>>> {
        let mut has = 0;
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only.
            check(|err| unsafe { ex_has_page_labels(ctx, self.raw.as_ptr(), &mut has, err) })
        })?;
        if has == 0 {
            return Ok(None);
        }
        let count =
            i32::try_from(self.page_count()?).map_err(|_| MuError::argument("too many pages"))?;
        let mut buffer = [0 as core::ffi::c_char; 128];
        let size = buffer.len() as core::ffi::c_int;
        let labels = (0..count)
            .map(|number| {
                with_context(|ctx| {
                    // SAFETY: the document is live and used by this thread only; the shim writes at most `size`
                    // bytes, the last a NUL.
                    check(|err| unsafe {
                        ex_page_label(
                            ctx,
                            self.raw.as_ptr(),
                            number,
                            buffer.as_mut_ptr(),
                            size,
                            err,
                        )
                    })
                })?;
                // SAFETY: the shim always NUL-terminates within the buffer.
                let label = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) };
                Ok(label.to_string_lossy().into_owned())
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(labels))
    }

    /// Loads page `index`, counting from zero.
    ///
    /// # Errors
    ///
    /// The index is past the last page, or the page can't be loaded.
    pub fn load_page(&self, index: usize) -> Result<Page<'_>> {
        let number =
            i32::try_from(index).map_err(|_| MuError::argument("page index out of range"))?;
        let mut raw = ptr::null_mut();
        with_context(|ctx| {
            // SAFETY: the document is live and used by this thread only.
            check(|err| unsafe { ex_load_page(ctx, self.raw.as_ptr(), number, &mut raw, err) })
        })?;
        Ok(Page::new(
            NonNull::new(raw).expect("ex_load_page succeeded with a page"),
        ))
    }

    /// The table of contents; empty when the document has none.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the outline.
    pub fn outline(&self) -> Result<Vec<OutlineItem>> {
        outline::load(self.raw)
    }

    /// Reads comprehensive PDF properties (version, linearization, Page 1 crop box size, permissions, `/Info`
    /// dictionary metadata, and referenced fonts) directly from this open document without re-reading from disk.
    ///
    /// Returns `Ok(None)` when this document is not a PDF.
    ///
    /// # Errors
    ///
    /// MuPDF fails while inspecting the document.
    pub fn pdf_document_properties(&self) -> Result<Option<PdfDocumentProperties>> {
        let raw = with_context(|ctx| {
            let mut buf = ptr::null_mut();
            // SAFETY: the document is live and used by this thread only; `buf` receives an owned MuPDF buffer.
            check(|err| unsafe {
                ex_pdf_document_properties(ctx, self.raw.as_ptr(), &mut buf, err)
            })?;
            // SAFETY: `buf` is a newly allocated MuPDF buffer owned by us.
            Ok(unsafe { buffer::into_string(ctx, buf) })
        })?;
        Ok(parse_pdf_document_properties(&raw))
    }
}

fn font_sort_key(name: &str) -> String {
    let bytes = name.as_bytes();
    let stripped =
        if bytes.len() > 7 && bytes[6] == b'+' && bytes[..6].iter().all(u8::is_ascii_uppercase) {
            &name[7..]
        } else {
            name
        };
    stripped.to_ascii_lowercase()
}

fn parse_pdf_document_properties(raw: &str) -> Option<PdfDocumentProperties> {
    if raw.is_empty() {
        return None;
    }
    let mut props = PdfDocumentProperties {
        pdf_version: None,
        linearized: false,
        tagged: false,
        direction: None,
        encryption: None,
        page_size_pt: None,
        can_print: true,
        can_copy: true,
        can_annotate: true,
        can_modify: true,
        info: Vec::new(),
        fonts: Vec::new(),
    };
    for line in raw.lines() {
        let mut parts = line.split('\t');
        let Some(tag) = parts.next() else {
            continue;
        };
        match tag {
            "V" => {
                if let Some(ver) = parts.next()
                    && !ver.is_empty()
                {
                    props.pdf_version = Some(ver.to_owned());
                }
            }
            "L" => {
                if let Some(flag) = parts.next() {
                    props.linearized = flag == "1";
                }
            }
            "T" => {
                if let Some(flag) = parts.next() {
                    props.tagged = flag == "1";
                }
            }
            "D" => {
                if let Some(dir) = parts.next()
                    && !dir.is_empty()
                {
                    props.direction = Some(dir.to_owned());
                }
            }
            "E" => {
                if let Some(enc) = parts.next()
                    && !enc.is_empty()
                {
                    props.encryption = Some(enc.to_owned());
                }
            }
            "S" => {
                if let (Some(w_str), Some(h_str)) = (parts.next(), parts.next())
                    && let (Ok(w), Ok(h)) = (w_str.parse::<f32>(), h_str.parse::<f32>())
                    && w.is_finite()
                    && h.is_finite()
                    && w > 0.0
                    && h > 0.0
                {
                    props.page_size_pt = Some((w, h));
                }
            }
            "P" => {
                if let (Some(p), Some(c), Some(a), Some(m)) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                {
                    props.can_print = p == "1";
                    props.can_copy = c == "1";
                    props.can_annotate = a == "1";
                    props.can_modify = m == "1";
                }
            }
            "I" => {
                if let (Some(key), Some(val)) = (parts.next(), parts.next())
                    && !key.is_empty()
                    && !val.is_empty()
                {
                    props.info.push((key.to_owned(), val.to_owned()));
                }
            }
            "F" => {
                if let (Some(name), Some(subtype), Some(encoding), Some(emb), Some(sub)) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) && !name.is_empty()
                {
                    let flags = parts
                        .next()
                        .and_then(|f| f.parse::<u32>().ok())
                        .unwrap_or(0);
                    let font = PdfFontInfo {
                        name: name.to_owned(),
                        subtype: subtype.to_owned(),
                        encoding: encoding.to_owned(),
                        embedded: emb == "1",
                        subset: sub == "1",
                        flags,
                    };
                    if !props.fonts.contains(&font) {
                        props.fonts.push(font);
                    }
                }
            }
            _ => {}
        }
    }
    props.fonts.sort_by(|a, b| {
        font_sort_key(&a.name)
            .cmp(&font_sort_key(&b.name))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.subtype.cmp(&b.subtype))
            .then_with(|| a.encoding.cmp(&b.encoding))
    });
    Some(props)
}

/// Inserts Unicode soft hyphens (`\u{00AD}`) into `word` using MuPDF's built-in Typst-parity
/// Liang-Knuth English hyphenation patterns.
///
/// Short words (`< 5` bytes), words containing NUL, or words over 128 bytes are returned unchanged.
pub fn hyphenate_word(word: &str) -> String {
    if word.len() < 5 || word.len() > 128 || word.as_bytes().contains(&0) {
        return word.to_owned();
    }
    let out_cap = word.len().saturating_mul(3).saturating_add(16);
    let mut buf = vec![0u8; out_cap];
    let ok = with_context(|ctx| {
        check(|err| {
            // SAFETY: `word` bytes are valid for `word.len()`, `buf` is writable for `out_cap`.
            unsafe {
                ex_hyphenate_word(
                    ctx,
                    word.as_ptr().cast(),
                    word.len() as core::ffi::c_int,
                    buf.as_mut_ptr().cast(),
                    out_cap as core::ffi::c_int,
                    err,
                )
            }
        })
    });
    if ok.is_err() {
        return word.to_owned();
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..nul].to_vec()).unwrap_or_else(|_| word.to_owned())
}

/// `path` as the shim takes it: NUL-terminated UTF-8.
pub(crate) fn c_path(path: &Path) -> Result<CString> {
    let path = path
        .to_str()
        .ok_or_else(|| MuError::argument("the path is not valid UTF-8"))?;
    CString::new(path).map_err(|_| MuError::argument("the path contains a NUL character"))
}

impl Drop for Document {
    fn drop(&mut self) {
        // SAFETY: we own the document; its pages borrowed it and are gone.
        drop_with_context(|ctx| unsafe { ex_drop_document(ctx, self.raw.as_ptr()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Background, Matrix};

    #[test]
    fn build_reflow_css_escapes_font_and_appends_custom_css() {
        assert_eq!(build_reflow_css(None, None), None);
        assert_eq!(build_reflow_css(Some("  "), Some("")), None);

        let css = build_reflow_css(Some("Georgia"), Some("p { line-height: 1.6; }"))
            .expect("should build combined CSS");
        assert!(css.contains(r#"font-family: "Georgia", serif !important;"#));
        assert!(css.contains("p { line-height: 1.6; }"));
    }

    #[test]
    fn markdown_reflow_applies_custom_css_and_system_font() {
        let md = b"# Heading\n\nHello **Markdown** world with custom typography.\n";
        let mut doc = Document::from_bytes(md, "notes.md").expect("open markdown");
        assert!(doc.is_reflowable().expect("reflowable check"));

        let reflow = Reflow {
            width: 320.0,
            height: 240.0,
            font_size: 14.0,
        };
        doc.set_reflow_style(&ReflowStyle::default())
            .expect("default style");
        doc.reflow(reflow, None).expect("default reflow");
        let default_pixels = {
            let page = doc.load_page(0).expect("page 0");
            page.render(&Matrix::scale(1.0, 1.0), Background::White)
                .expect("render default")
                .samples()
                .to_vec()
        };

        let styled_css = build_reflow_css(
            crate::system_font_families().first().map(String::as_str),
            Some("body { color: #b00020 !important; }"),
        );
        doc.set_reflow_style(&ReflowStyle {
            use_document_css: true,
            user_css: styled_css,
            ..ReflowStyle::default()
        })
        .expect("apply custom style");
        doc.reflow(reflow, None).expect("styled reflow");
        let styled_pixels = {
            let page = doc.load_page(0).expect("page 0");
            page.render(&Matrix::scale(1.0, 1.0), Background::White)
                .expect("render styled")
                .samples()
                .to_vec()
        };

        assert_ne!(
            default_pixels, styled_pixels,
            "custom CSS and system font should visibly change rendered Markdown pixels"
        );
    }

    /// Minimal uncompressed (STORE) ZIP builder for self-contained OFD unit tests.
    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let offset = u32::try_from(out.len()).expect("zip offset fits u32");
            let crc = crc32(data);
            let len = u32::try_from(data.len()).expect("entry len fits u32");
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

            // Local file header
            out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // STORE
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            // Central directory header
            central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = u32::try_from(out.len()).expect("cd offset fits u32");
        let cd_size = u32::try_from(central.len()).expect("cd size fits u32");
        let count = u16::try_from(entries.len()).expect("entry count fits u16");
        out.extend_from_slice(&central);

        // End of central directory
        out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn native_ofd_handler_opens_extracts_text_outline_and_renders() {
        let ofd_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" DocType="OFD" Version="1.1">
  <ofd:DocBody>
    <ofd:DocInfo>
      <ofd:Title>Ecclesia OFD Smoke Test</ofd:Title>
      <ofd:Author>EcclesiaPDF</ofd:Author>
    </ofd:DocInfo>
    <ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#;

        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:PageArea>
      <ofd:PhysicalBox>0 0 210 297</ofd:PhysicalBox>
    </ofd:PageArea>
    <ofd:PublicRes>PublicRes.xml</ofd:PublicRes>
  </ofd:CommonData>
  <ofd:Pages>
    <ofd:Page ID="10" BaseLoc="Pages/Page_0/Content.xml"/>
  </ofd:Pages>
  <ofd:Outlines>
    <ofd:OutlineElem Title="Chapter One">
      <ofd:Actions>
        <ofd:Action>
          <ofd:Goto><ofd:Dest PageID="10"/></ofd:Goto>
        </ofd:Action>
      </ofd:Actions>
    </ofd:OutlineElem>
  </ofd:Outlines>
</ofd:Document>"#;

        let res_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:Fonts>
    <ofd:Font ID="1" FontName="Helvetica" FamilyName="Helvetica"/>
  </ofd:Fonts>
</ofd:Res>"#;

        let page_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content>
    <ofd:Layer ID="20" Type="Body">
      <ofd:PathObject ID="21" Boundary="20 20 80 12" Fill="true" Stroke="true" LineWidth="0.5">
        <ofd:FillColor Value="220 235 255"/>
        <ofd:StrokeColor Value="30 80 160"/>
        <ofd:AbbreviatedData>M 0 0 L 80 0 L 80 12 L 0 12 C</ofd:AbbreviatedData>
      </ofd:PathObject>
      <ofd:TextObject ID="22" Boundary="22 22 76 10" Font="1" Size="5">
        <ofd:FillColor Value="15 20 30"/>
        <ofd:TextCode X="0" Y="7">Hello OFD</ofd:TextCode>
      </ofd:TextObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;

        let archive = build_stored_zip(&[
            ("OFD.xml", ofd_xml),
            ("Doc_0/Document.xml", doc_xml),
            ("Doc_0/PublicRes.xml", res_xml),
            ("Doc_0/Pages/Page_0/Content.xml", page_xml),
        ]);

        let doc = Document::from_bytes(&archive, "sample.ofd").expect("open native OFD");
        assert_eq!(doc.page_count().expect("page count"), 1);
        assert!(!doc.is_reflowable().expect("fixed-layout OFD"));

        let outline = doc.outline().expect("outline");
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].title, "Chapter One");
        assert_eq!(outline[0].page, Some(0));

        let page = doc.load_page(0).expect("load page 0");
        let bounds = page.bounds().expect("page bounds");
        assert!(
            (bounds.x1 - 595.28).abs() < 1.0,
            "A4 width expected: {bounds:?}"
        );
        assert!(
            (bounds.y1 - 841.89).abs() < 1.0,
            "A4 height expected: {bounds:?}"
        );

        let extracted = page.text(None).expect("stext").text().expect("text");
        assert!(
            extracted.contains("Hello OFD"),
            "expected 'Hello OFD' in extracted OFD text, got: {extracted:?}"
        );

        let pix = page
            .render(&Matrix::scale(0.5, 0.5), Background::White)
            .expect("render OFD page");
        assert!(
            pix.samples().iter().any(|&b| b < 250),
            "rendered OFD page should contain visible drawn content"
        );
    }

    #[test]
    fn parse_pdf_document_properties_extracts_all_fields_and_sorts_fonts() {
        assert_eq!(parse_pdf_document_properties(""), None);

        let raw = "\
V\t1.7\n\
L\t1\n\
S\t612.0000\t792.0000\n\
P\t1\t1\t0\t1\n\
I\tTitle\tSample Doc\n\
I\tCreationDate\tD:20260814102530-04'00'\n\
F\tTimes-Roman\tType1\tWinAnsiEncoding\t0\t0\n\
F\tABCDEF+Calibri\tCIDFontType2\tIdentity-H\t1\t1\n\
F\tABCDEF+Calibri\tCIDFontType2\tIdentity-H\t1\t1\n";

        let props = parse_pdf_document_properties(raw).expect("parsed properties");
        assert_eq!(props.pdf_version.as_deref(), Some("1.7"));
        assert!(props.linearized);
        assert_eq!(props.page_size_pt, Some((612.0, 792.0)));
        assert!(props.can_print);
        assert!(props.can_copy);
        assert!(!props.can_annotate);
        assert!(props.can_modify);
        assert_eq!(props.info.len(), 2);
        assert_eq!(props.fonts.len(), 2);
        assert_eq!(props.fonts[0].name, "ABCDEF+Calibri");
        assert!(props.fonts[0].embedded);
        assert!(props.fonts[0].subset);
        assert_eq!(props.fonts[1].name, "Times-Roman");
        assert!(!props.fonts[1].embedded);
        assert!(!props.fonts[1].subset);
    }

    #[test]
    fn pdf_document_properties_reads_open_pdf_and_returns_none_for_non_pdf() {
        let md = Document::from_bytes(b"# Hello\n", "hello.md").expect("open md");
        assert_eq!(md.pdf_document_properties().expect("md props"), None);

        let pdf_bytes =
            crate::html_to_pdf("<p>Hello Document Properties</p>", "", 612.0).expect("build pdf");
        let pdf = Document::from_bytes(&pdf_bytes, "sample.pdf").expect("open pdf");
        let props = pdf
            .pdf_document_properties()
            .expect("pdf props")
            .expect("should be Some for PDF");
        assert!(props.pdf_version.is_some());
        assert!(props.page_size_pt.is_some());
        assert!(props.can_print);
        assert!(props.can_copy);
        assert!(
            !props.fonts.is_empty(),
            "expected at least one font in rendered PDF"
        );
    }

    #[test]
    fn hyphenate_word_inserts_soft_hyphens_with_typst_liang_knuth() {
        let hyph = hyphenate_word("internationalization");
        assert!(
            hyph.contains('\u{00AD}'),
            "expected soft hyphens in {hyph:?}"
        );
        assert_eq!(hyph.replace('\u{00AD}', ""), "internationalization");
        assert_eq!(hyphenate_word("text"), "text");
    }

    #[test]
    fn reflow_style_eq_and_hash_track_markdown_math_font_size_pt() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash as _, Hasher as _};

        let hash_of = |style: &ReflowStyle| {
            let mut h = DefaultHasher::new();
            style.hash(&mut h);
            h.finish()
        };

        let default_style = ReflowStyle::default();
        let nan_style = ReflowStyle {
            markdown_math_font_size_pt: Some(f32::NAN),
            ..ReflowStyle::default()
        };
        assert_eq!(default_style, nan_style);
        assert_eq!(hash_of(&default_style), hash_of(&nan_style));

        let math_14 = ReflowStyle {
            markdown_math_font_size_pt: Some(14.0),
            ..ReflowStyle::default()
        };
        let math_18 = ReflowStyle {
            markdown_math_font_size_pt: Some(18.0),
            ..ReflowStyle::default()
        };
        assert_ne!(default_style, math_14);
        assert_ne!(math_14, math_18);
        assert_ne!(hash_of(&math_14), hash_of(&math_18));
    }
}
