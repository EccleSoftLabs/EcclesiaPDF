//! HTML laid out by MuPDF's story engine into a one-page PDF (A.20's dynamic stamps).

use core::ptr;
use std::ffi::CString;

use ecclesia_mupdf_sys::{ex_html_to_paged_pdf, ex_html_to_pdf, ex_merge_pdf_chunks_with_footers};

use crate::buffer;
use crate::context::{check, with_context};
use crate::error::{MuError, Result};

/// Standard ISO 216 A4 page width in PDF points (210 mm).
pub const A4_WIDTH_PT: f32 = 595.28;
/// Standard ISO 216 A4 page height in PDF points (297 mm).
pub const A4_HEIGHT_PT: f32 = 841.89;

/// `html`, styled by `css`, laid out `width` points wide, as a one-page PDF just as tall as the text.
///
/// # Errors
///
/// The HTML or the CSS holds a NUL, or MuPDF can't lay it out or write the PDF.
pub fn html_to_pdf(html: &str, css: &str, width: f32) -> Result<Vec<u8>> {
    let html = CString::new(html).map_err(|_| MuError::argument("the HTML contains a NUL"))?;
    let css = CString::new(css).map_err(|_| MuError::argument("the CSS contains a NUL"))?;
    with_context(|ctx| {
        let mut buf = ptr::null_mut();
        // SAFETY: both strings are NUL-terminated and outlive the call; `buf` receives a new buffer.
        check(|err| unsafe {
            ex_html_to_pdf(ctx, html.as_ptr(), css.as_ptr(), width, &mut buf, err)
        })?;
        // SAFETY: `buf` is a new buffer we own.
        Ok(unsafe { buffer::into_vec(ctx, buf) })
    })
}

/// Lays `html`, styled by `css`, out across pages of arbitrary dimensions (`page_width_pt` x
/// `page_height_pt`) at `font_size` points with optional centered `1/n` page footers.
///
/// # Errors
///
/// The dimensions are non-positive, the HTML or CSS contains an interior NUL, or MuPDF fails to
/// lay out or write the PDF.
pub fn html_to_paged_pdf(
    html: &str,
    css: &str,
    page_width_pt: f32,
    page_height_pt: f32,
    font_size: f32,
    page_numbers: bool,
) -> Result<Vec<u8>> {
    if !page_width_pt.is_finite()
        || !page_height_pt.is_finite()
        || page_width_pt < 36.0
        || page_height_pt < 36.0
    {
        return Err(MuError::argument(
            "page dimensions must be finite and at least 36 pt",
        ));
    }
    let html = CString::new(html).map_err(|_| MuError::argument("the HTML contains a NUL"))?;
    let css = CString::new(css).map_err(|_| MuError::argument("the CSS contains a NUL"))?;
    let margin_x = (page_width_pt * 0.09).clamp(18.0, 54.0);
    let margin_top = (page_height_pt * 0.065).clamp(18.0, 54.0);
    let margin_bottom = (page_height_pt * 0.07).clamp(24.0, 60.0);
    let mode = if page_numbers { 1 } else { -1 };
    with_context(|ctx| {
        let mut buf = ptr::null_mut();
        // SAFETY: both strings are NUL-terminated and outlive the call; `buf` receives a new buffer.
        check(|err| unsafe {
            ex_html_to_paged_pdf(
                ctx,
                html.as_ptr(),
                css.as_ptr(),
                page_width_pt,
                page_height_pt,
                margin_x,
                margin_top,
                margin_bottom,
                font_size.clamp(6.0, 48.0),
                mode,
                ptr::null(),
                &mut buf,
                err,
            )
        })?;
        // SAFETY: `buf` is a new buffer we own.
        Ok(unsafe { buffer::into_vec(ctx, buf) })
    })
}

/// Lays `html`, styled by `css`, out across standard A4 (`595.28 × 841.89 pt`) PDF pages at
/// `font_size` points (typically `12.0`) with generous document margins and centered `1/n` page
/// numbers at the bottom of every page.
///
/// # Errors
///
/// The HTML or CSS contains an interior NUL, or MuPDF fails to lay out or write the PDF.
pub fn html_to_a4_pdf(html: &str, css: &str, font_size: f32) -> Result<Vec<u8>> {
    html_to_a4_pdf_with_orientation(html, css, font_size, false)
}

/// Lays `html`, styled by `css`, out across standard A4 PDF pages in portrait (`595.28 × 841.89 pt`)
/// or landscape (`841.89 × 595.28 pt`) orientation at `font_size` points with generous document
/// margins and centered `1/n` page numbers at the bottom of every page.
///
/// # Errors
///
/// The HTML or CSS contains an interior NUL, or MuPDF fails to lay out or write the PDF.
pub fn html_to_a4_pdf_with_orientation(
    html: &str,
    css: &str,
    font_size: f32,
    landscape: bool,
) -> Result<Vec<u8>> {
    html_to_a4_pdf_with_options(html, css, font_size, landscape, None)
}

/// Lays `html`, styled by `css`, out across standard A4 PDF pages in portrait (`595.28 × 841.89 pt`)
/// or landscape (`841.89 × 595.28 pt`) orientation at `font_size` points with generous document
/// margins and centered `1/n` page numbers styled with `footer_font_family` when set.
///
/// # Errors
///
/// The HTML, CSS, or font family contains an interior NUL, or MuPDF fails to lay out or write the PDF.
pub fn html_to_a4_pdf_with_options(
    html: &str,
    css: &str,
    font_size: f32,
    landscape: bool,
    footer_font_family: Option<&str>,
) -> Result<Vec<u8>> {
    let html = CString::new(html).map_err(|_| MuError::argument("the HTML contains a NUL"))?;
    let css = CString::new(css).map_err(|_| MuError::argument("the CSS contains a NUL"))?;
    let footer_font = footer_font_family
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| CString::new(s).map_err(|_| MuError::argument("the footer font contains a NUL")))
        .transpose()?;
    let (page_w, page_h) = if landscape {
        (A4_HEIGHT_PT, A4_WIDTH_PT)
    } else {
        (A4_WIDTH_PT, A4_HEIGHT_PT)
    };
    with_context(|ctx| {
        let mut buf = ptr::null_mut();
        // SAFETY: all strings are NUL-terminated and outlive the call; `buf` receives a new buffer.
        check(|err| unsafe {
            ex_html_to_paged_pdf(
                ctx,
                html.as_ptr(),
                css.as_ptr(),
                page_w,
                page_h,
                54.0,
                54.0,
                60.0,
                font_size,
                1,
                footer_font.as_ref().map_or(ptr::null(), |f| f.as_ptr()),
                &mut buf,
                err,
            )
        })?;
        // SAFETY: `buf` is a new buffer we own.
        Ok(unsafe { buffer::into_vec(ctx, buf) })
    })
}

/// Streams `html` styled by `css` directly into an A4 PDF chunk without page footers or
/// intermediate display lists (used for parallel multi-chunk Markdown compilation).
///
/// When `compress` is `true`, page content streams are compressed in parallel on the calling
/// worker thread so the final merged PDF is compact and fast to serialize.
///
/// # Errors
///
/// The HTML or CSS contains an interior NUL, or MuPDF fails to lay out or write the PDF chunk.
pub fn html_to_a4_pdf_chunk(
    html: &str,
    css: &str,
    font_size: f32,
    landscape: bool,
    compress: bool,
) -> Result<Vec<u8>> {
    let html = CString::new(html).map_err(|_| MuError::argument("the HTML contains a NUL"))?;
    let css = CString::new(css).map_err(|_| MuError::argument("the CSS contains a NUL"))?;
    let (page_w, page_h) = if landscape {
        (A4_HEIGHT_PT, A4_WIDTH_PT)
    } else {
        (A4_WIDTH_PT, A4_HEIGHT_PT)
    };
    let mode = if compress { -1 } else { 0 };
    with_context(|ctx| {
        let mut buf = ptr::null_mut();
        // SAFETY: both strings are NUL-terminated and outlive the call; `buf` receives a new buffer.
        check(|err| unsafe {
            ex_html_to_paged_pdf(
                ctx,
                html.as_ptr(),
                css.as_ptr(),
                page_w,
                page_h,
                54.0,
                54.0,
                60.0,
                font_size,
                mode,
                ptr::null(),
                &mut buf,
                err,
            )
        })?;
        // SAFETY: `buf` is a new buffer we own.
        Ok(unsafe { buffer::into_vec(ctx, buf) })
    })
}

/// Merges an ordered slice of in-memory PDF chunks into a single PDF document and optionally
/// stamps centered `1/n` page footers on every page with the footer font embedded once.
///
/// # Errors
///
/// Returns an error if `chunks` is empty, `footer_font_family` contains a NUL, or MuPDF fails to
/// graft or serialize the merged PDF.
pub fn merge_pdf_chunks_with_footers(
    chunks: &[&[u8]],
    margin_bottom: f32,
    page_numbers: bool,
    footer_font_family: Option<&str>,
) -> Result<Vec<u8>> {
    if chunks.is_empty() {
        return Err(MuError::argument("merge requires at least one PDF chunk"));
    }
    let footer_font = footer_font_family
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| CString::new(s).map_err(|_| MuError::argument("the footer font contains a NUL")))
        .transpose()?;
    let ptrs: Vec<*const u8> = chunks.iter().map(|c| c.as_ptr()).collect();
    let lens: Vec<usize> = chunks.iter().map(|c| c.len()).collect();
    with_context(|ctx| {
        let mut buf = ptr::null_mut();
        // SAFETY: `ptrs`, `lens`, `chunks`, and `footer_font` all outlive the FFI call.
        check(|err| unsafe {
            ex_merge_pdf_chunks_with_footers(
                ctx,
                ptrs.as_ptr(),
                lens.as_ptr(),
                chunks.len(),
                margin_bottom,
                i32::from(page_numbers),
                footer_font.as_ref().map_or(ptr::null(), |f| f.as_ptr()),
                &mut buf,
                err,
            )
        })?;
        // SAFETY: `buf` is a new buffer we own.
        Ok(unsafe { buffer::into_vec(ctx, buf) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    #[test]
    fn html_becomes_a_page_as_tall_as_its_text() {
        let pdf = html_to_pdf(
            "<p>APPROVED</p><p>Ada, 2026-11-16</p>",
            "p { margin: 0 }",
            200.0,
        )
        .expect("pdf");
        let document = Document::from_bytes(&pdf, "application/pdf").expect("open");
        let bounds = document
            .load_page(0)
            .expect("page")
            .bounds()
            .expect("bounds");
        assert!((bounds.x1 - bounds.x0 - 200.0).abs() < 0.5, "{bounds:?}");
        let height = bounds.y1 - bounds.y0;
        assert!(height > 12.0 && height < 100.0, "two lines tall: {height}");
    }

    #[test]
    fn html_to_a4_pdf_paginates_with_a4_bounds_and_footers() {
        let mut body = String::from("<h1>Paginated Report</h1>");
        for i in 1..=70 {
            body.push_str(&format!(
                "<p>Paragraph {i}: verifying multi-page ISO A4 pagination and centered 1/n footer numbering.</p>"
            ));
        }
        let html = format!("<!DOCTYPE html><html><body>{body}</body></html>");
        let pdf = html_to_a4_pdf(&html, "body { font-size: 12pt; line-height: 1.5; }", 12.0)
            .expect("html_to_a4_pdf");
        let document = Document::from_bytes(&pdf, "application/pdf").expect("open");
        let total = document.page_count().expect("page count");
        assert!(total >= 2, "expected multiple A4 pages, got {total}");

        for p in 0..total {
            let page = document.load_page(p).expect("load page");
            let bounds = page.bounds().expect("bounds");
            let width = bounds.x1 - bounds.x0;
            let height = bounds.y1 - bounds.y0;
            assert!(
                (width - A4_WIDTH_PT).abs() < 0.5 && (height - A4_HEIGHT_PT).abs() < 0.5,
                "page {p} must be A4 ({A4_WIDTH_PT}x{A4_HEIGHT_PT}), got {width}x{height}"
            );
            let text = page.text(None).expect("stext").text().expect("text");
            let footer = format!("{}/{}", p + 1, total);
            assert!(
                text.contains(&footer),
                "page {} should contain footer `{footer}`, got: {text:?}",
                p + 1
            );
        }
    }

    #[test]
    fn chunked_pdf_merge_stamps_continuous_footers_on_all_pages() {
        let css = "body { font-size: 12pt; line-height: 1.5; }";
        let mut raw_chunks = Vec::new();
        for c in 1..=3 {
            let mut body = format!("<h1>Chapter {c}</h1>");
            for i in 1..=35 {
                body.push_str(&format!(
                    "<p>Chunk {c} paragraph {i}: parallel streaming layout test text.</p>"
                ));
            }
            let html = format!("<!DOCTYPE html><html><body>{body}</body></html>");
            raw_chunks
                .push(html_to_a4_pdf_chunk(&html, css, 12.0, false, true).expect("render chunk"));
        }
        let refs: Vec<&[u8]> = raw_chunks.iter().map(Vec::as_slice).collect();
        let merged = merge_pdf_chunks_with_footers(&refs, 60.0, true, None).expect("merge chunks");
        let doc = Document::from_bytes(&merged, "application/pdf").expect("open merged");
        let total = doc.page_count().expect("page count");
        assert!(total >= 3, "expected at least 3 pages, got {total}");

        for p in [0, total - 1] {
            let page = doc.load_page(p).expect("load page");
            let bounds = page.bounds().expect("bounds");
            assert!((bounds.x1 - bounds.x0 - A4_WIDTH_PT).abs() < 0.5);
            assert!((bounds.y1 - bounds.y0 - A4_HEIGHT_PT).abs() < 0.5);
            let text = page.text(None).expect("stext").text().expect("text");
            let expected = format!("{}/{}", p + 1, total);
            assert!(
                text.contains(&expected),
                "page {} missing footer `{expected}` in {text:?}",
                p + 1
            );
        }
    }
}
