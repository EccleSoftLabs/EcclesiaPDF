//! HTML laid out by MuPDF's story engine into a one-page PDF (A.20's dynamic stamps).

use core::ptr;
use std::ffi::CString;

use ecclesia_mupdf_sys::{ex_html_to_paged_pdf, ex_html_to_pdf};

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
}
