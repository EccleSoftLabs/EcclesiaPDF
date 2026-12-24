//! Safe Rust API over upstream Artifex MuPDF 1.28.7 (ADR 0003, plan §6.3, K.3).
//!
//! Every call goes through `ecclesia-mupdf-sys`'s C shim, which catches MuPDF's errors, so failures come back as
//! [`MuError`] and no `longjmp` crosses a Rust frame. Owned MuPDF objects are Rust types whose `Drop` releases them.
//!
//! # Threads
//!
//! MuPDF needs a context per thread. This crate keeps one per thread, cloned on first use from a process-wide base
//! context that has real locks, so callers never see contexts. What may cross threads is in the types:
//!
//! | Type | Send | Sync | Why |
//! | --- | --- | --- | --- |
//! | [`Document`] | yes | no | usable from one thread at a time; share it behind a `Mutex` |
//! | [`Page`], [`Annot`], [`StextPage`], [`Writer`] | no | no | tied to their document and thread |
//! | [`DisplayList`] | yes | yes | immutable; render it from several threads at once |
//! | [`Pixmap`] | yes | yes | owned pixels |

mod annot;
mod attachment;
mod buffer;
mod context;
mod cookie;
mod display_list;
mod document;
mod edit;
mod error;
mod exchange;
mod fonts;
mod geometry;
mod html;
mod image;
mod jxl;
mod layer;
mod link;
mod outline;
mod page;
mod pixmap;
mod system_fonts;
mod text;
mod writer;

pub use annot::{Align, Annot, AnnotData, AnnotKind, Intent, LineEnd};
pub use attachment::Attachment;
pub use cookie::Cookie;
pub use display_list::DisplayList;
pub use document::{
    Document, PdfDocumentProperties, PdfFontInfo, Reflow, ReflowStyle, build_reflow_css,
    build_reflow_css_with_mono, hyphenate_word,
};
pub use edit::{
    CompressFlags, CompressStats, Edit, Forms, MergeOutlineMode, MergeSourceBytes, NewOutlineEntry,
    OutlineChange, PdfPageBoxEdit, PdfPageBoxKind, PdfPageLabelRange, RedactionFlags,
    RedactionSpec, Save, StampArt, UndoState, compress_pdf_bytes, decrypt_pdf_bytes,
    encrypt_pdf_bytes_aes256, insert_blank_page_bytes, merge_pdf_bytes, pdf_info_entries,
    read_pdf_page_labels, rearrange_pdf_bytes, redact_pdf_bytes, rotate_pages_pdf_bytes,
    set_pdf_page_boxes_bytes, set_pdf_page_labels_bytes, uncrop_pdf_pages_bytes,
};
pub use error::{MuError, Result};
pub use geometry::{DevicePoint, DeviceRect, Matrix, PageBox, PagePoint, PageRect, Quad};
pub use html::{
    A4_HEIGHT_PT, A4_WIDTH_PT, html_to_a4_pdf, html_to_a4_pdf_chunk, html_to_a4_pdf_with_options,
    html_to_a4_pdf_with_orientation, html_to_paged_pdf, html_to_pdf, merge_pdf_chunks_with_footers,
};
pub use image::PageImage;
pub use layer::Layer;
pub use link::{Link, Target};
pub use outline::{OutlineItem, OutlineStyle};
pub use page::Page;
pub use pixmap::{Background, Pixmap};
pub use system_fonts::system_font_families;
pub use text::{StextPage, TextBlock, TextChar, TextLayout, TextLine};
pub use writer::Writer;
