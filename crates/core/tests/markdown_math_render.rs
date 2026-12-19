//! End-to-end integration tests and MuPDF visual rasterization verification for
//! Markdown LaTeX math rendering in EcclesiaPDF.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use ecclesia_core::formats::{ReflowStyle, build_reflow_css};
use ecclesia_core::markdown_pdf::{
    DEFAULT_MARKDOWN_FONT_SIZE_PT, markdown_to_html, markdown_to_html_with_font_size,
    render_markdown_to_a4_pdf, render_markdown_to_a4_pdf_with_style,
};
use ecclesia_mupdf::{A4_HEIGHT_PT, A4_WIDTH_PT, Background, Document, Matrix, Page, Pixmap};

const RENDER_SCALE: f32 = 2.0;

#[derive(Debug, Clone, Copy)]
struct InkMetrics {
    ink_pixels: usize,
    dark_ink_pixels: usize,
    min_x: u32,
    max_x: u32,
    min_y: u32,
    max_y: u32,
}

impl InkMetrics {
    fn width(self) -> u32 {
        if self.ink_pixels == 0 {
            0
        } else {
            self.max_x.saturating_sub(self.min_x) + 1
        }
    }

    fn height(self) -> u32 {
        if self.ink_pixels == 0 {
            0
        } else {
            self.max_y.saturating_sub(self.min_y) + 1
        }
    }
}

fn count_svg_elements(html: &str) -> usize {
    html.matches("<svg").count()
}

fn render_page_rgb(page: &Page<'_>, scale: f32) -> Pixmap {
    page.render(&Matrix::scale(scale, scale), Background::White)
        .expect("render PDF page to RGB pixmap")
}

fn analyze_ink(pixmap: &Pixmap, y_start_frac: f32, y_end_frac: f32) -> InkMetrics {
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    let stride = pixmap.stride();
    let components = pixmap.components();
    assert!(
        components >= 3,
        "expected RGB/RGBA pixmap, got {components} components"
    );
    let samples = pixmap.samples();

    let y0 = ((height as f32) * y_start_frac).clamp(0.0, height as f32) as usize;
    let y1 = ((height as f32) * y_end_frac).clamp(0.0, height as f32) as usize;

    let mut ink_pixels = 0usize;
    let mut dark_ink_pixels = 0usize;
    let mut min_x = u32::MAX;
    let mut max_x = 0u32;
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;

    for y in y0..y1 {
        let row_offset = y * stride;
        for x in 0..width {
            let offset = row_offset + x * components;
            let r = samples[offset];
            let g = samples[offset + 1];
            let b = samples[offset + 2];

            if r < 220 || g < 220 || b < 220 {
                ink_pixels += 1;
                let xu = x as u32;
                let yu = y as u32;
                if xu < min_x {
                    min_x = xu;
                }
                if xu > max_x {
                    max_x = xu;
                }
                if yu < min_y {
                    min_y = yu;
                }
                if yu > max_y {
                    max_y = yu;
                }
            }
            if r < 160 && g < 160 && b < 160 {
                dark_ink_pixels += 1;
            }
        }
    }

    InkMetrics {
        ink_pixels,
        dark_ink_pixels,
        min_x,
        max_x,
        min_y,
        max_y,
    }
}

fn write_ppm_p6(path: &Path, pixmap: &Pixmap) {
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    let stride = pixmap.stride();
    let components = pixmap.components();
    assert!(components >= 3, "PPM P6 requires at least 3 color channels");
    let samples = pixmap.samples();

    let header = format!("P6\n{width} {height}\n255\n");
    let mut out = Vec::with_capacity(header.len() + width * height * 3);
    out.extend_from_slice(header.as_bytes());
    for y in 0..height {
        let row_offset = y * stride;
        for x in 0..width {
            let offset = row_offset + x * components;
            out.extend_from_slice(&samples[offset..offset + 3]);
        }
    }
    fs::write(path, &out).expect("write binary PPM P6 image");
}

fn maybe_dump_page_ppm(filename: &str, pixmap: &Pixmap) {
    if let Some(dir) = std::env::var_os("ECCLESIA_DUMP_MATH_PPM_DIR")
        && !dir.is_empty()
    {
        let dir_path = PathBuf::from(dir);
        fs::create_dir_all(&dir_path).expect("create ECCLESIA_DUMP_MATH_PPM_DIR directory");
        write_ppm_p6(&dir_path.join(filename), pixmap);
    }
}

fn open_and_verify_a4_pdf(pdf: &[u8]) -> (Document, Vec<String>) {
    let doc = Document::from_bytes(pdf, "application/pdf").expect("open generated A4 PDF");
    let total = doc.page_count().expect("read page count");
    assert!(total >= 1, "PDF must have at least one A4 page");

    let mut page_texts = Vec::with_capacity(total);
    for page_idx in 0..total {
        let page = doc.load_page(page_idx).expect("load A4 page");
        let bounds = page.bounds().expect("read page bounds");
        let width = bounds.width();
        let height = bounds.height();
        assert!(
            (width - A4_WIDTH_PT).abs() < 1.0 && (height - A4_HEIGHT_PT).abs() < 1.0,
            "page {} must be A4 ({A4_WIDTH_PT}x{A4_HEIGHT_PT} pt), got {width}x{height} pt",
            page_idx + 1
        );

        let text = page
            .text(None)
            .expect("extract stext page")
            .text()
            .expect("extract plain page text");
        let expected_footer = format!("{}/{total}", page_idx + 1);
        assert!(
            text.contains(&expected_footer),
            "page {} footer must contain `{expected_footer}`, got: {text:?}",
            page_idx + 1
        );
        page_texts.push(text);
    }

    (doc, page_texts)
}

fn slice_between<'a>(haystack: &'a str, open: &str, close: &str) -> &'a str {
    let start = haystack
        .find(open)
        .unwrap_or_else(|| panic!("expected `{open}` in HTML:\n{haystack}"));
    let after_open = &haystack[start + open.len()..];
    let end = after_open.find(close).unwrap_or_else(|| {
        panic!("expected closing `{close}` after `{open}` in HTML:\n{haystack}")
    });
    &after_open[..end]
}

#[test]
fn renders_inline_and_display_delimiters_without_raw_latex_leak() {
    let cases: &[(&str, &str)] = &[
        (
            "inline $...$ with underscores",
            "Inline sum $x_1 + x_2 = \\alpha$.",
        ),
        (
            "inline \\(...\\)",
            r"Inline fraction \(\frac{a_1}{b_2} + \alpha\).",
        ),
        (
            "single-line $$...$$",
            r"$$\frac{1}{2} + \alpha = \sum_{i=1}^{n} x_i$$",
        ),
        (
            "multi-line $$...$$",
            "$$\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n$$",
        ),
        (
            "display \\[...\\]",
            "\\[\n\\sum_{k=0}^{\\infty} \\frac{x^k}{k!} = e^x\n\\]",
        ),
        (
            "fenced ```math",
            "```math\n\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}\n```",
        ),
        (
            "fenced ```latex",
            "```latex\n\\frac{\\alpha + \\beta}{2} = \\gamma\n```",
        ),
        (
            "fenced ```tex",
            "```tex\n\\sum_{n=1}^{\\infty} \\frac{1}{n^2} = \\frac{\\pi^2}{6}\n```",
        ),
        (
            "bare \\begin{equation}",
            "\\begin{equation}\nE = \\frac{1}{2} m v^2 + m g h\n\\end{equation}",
        ),
        (
            "bare \\begin{align}",
            "\\begin{align}\na_1 + b_1 &= \\frac{\\alpha}{2} \\\\\na_2 + b_2 &= \\int_0^1 t\\,dt\n\\end{align}",
        ),
        (
            "bare \\begin{align*}",
            "\\begin{align*}\ny_1 &= \\sum_{i=1}^{n} x_i \\\\\ny_2 &= \\frac{1}{n} y_1\n\\end{align*}",
        ),
        (
            "bare \\begin{gather}",
            "\\begin{gather}\n\\alpha + \\beta = \\gamma \\\\\n\\int_0^1 x\\,dx = \\frac{1}{2}\n\\end{gather}",
        ),
        (
            "bare \\begin{cases}",
            "\\begin{cases}\nx_1 & x \\ge 0 \\\\\n-x_2 & x < 0\n\\end{cases}",
        ),
    ];

    let forbidden_leaks = [
        "\\frac",
        "\\sum",
        "\\int",
        "\\alpha",
        "\\begin{align}",
        "\\begin{align*}",
        "\\begin{equation}",
        "\\begin{gather}",
        "\\begin{cases}",
        "<em>",
    ];

    let mut combined = String::new();
    for (label, snippet) in cases {
        let html = markdown_to_html(snippet);
        let svgs = count_svg_elements(&html);
        assert!(
            svgs >= 1,
            "{label}: expected at least 1 <svg> element, got {svgs}.\nHTML:\n{html}"
        );
        for leak in forbidden_leaks {
            assert!(
                !html.contains(leak),
                "{label}: raw LaTeX or mangled tag `{leak}` leaked into HTML:\n{html}"
            );
        }
        combined.push_str(snippet);
        combined.push_str("\n\n");
    }

    let combined_html = markdown_to_html(&combined);
    let total_svgs = count_svg_elements(&combined_html);
    assert!(
        total_svgs >= cases.len(),
        "combined document should emit at least {} <svg> elements, got {total_svgs}.\nHTML:\n{combined_html}",
        cases.len()
    );
    for leak in forbidden_leaks {
        assert!(
            !combined_html.contains(leak),
            "combined document leaked `{leak}` into HTML:\n{combined_html}"
        );
    }

    let pdf = render_markdown_to_a4_pdf(&combined).expect("render combined delimiters to A4 PDF");
    let (doc, _) = open_and_verify_a4_pdf(&pdf);
    let page0 = doc.load_page(0).expect("load page 0");
    let pixmap = render_page_rgb(&page0, RENDER_SCALE);
    let ink = analyze_ink(&pixmap, 0.02, 0.85);
    assert!(
        ink.dark_ink_pixels >= 500,
        "expected visible rendered math ink on page 1, got {} dark ink pixels",
        ink.dark_ink_pixels
    );
}

#[test]
fn currency_and_escaped_dollars_are_not_treated_as_math() {
    let md = "Items cost $5 and $100 (or $5-$10), plus \\$42 literal, while $x + y = z$ is math.";
    let html = markdown_to_html(md);

    let svg_count = count_svg_elements(&html);
    assert_eq!(
        svg_count, 1,
        "expected exactly ONE <svg> (for $x + y = z$), got {svg_count}.\nHTML:\n{html}"
    );
    assert!(html.contains("$5"), "expected `$5` intact in HTML:\n{html}");
    assert!(
        html.contains("$100"),
        "expected `$100` intact in HTML:\n{html}"
    );
    assert!(
        html.contains("$10"),
        "expected `$10` intact in HTML:\n{html}"
    );
    assert!(
        html.contains("$42"),
        "expected `$42` intact in HTML:\n{html}"
    );

    // Inline code spans containing dollar signs must remain code, not math SVG.
    let code_md = "Run `echo $HOME` or compare `$a + b$` literally.";
    let code_html = markdown_to_html(code_md);
    assert_eq!(
        count_svg_elements(&code_html),
        0,
        "dollar signs inside inline code must not produce <svg>:\n{code_html}"
    );
    assert!(
        code_html.contains("<code>$a + b$</code>"),
        "inline code content must stay literal:\n{code_html}"
    );

    // Verify end-to-end PDF text retains currency literals.
    let pdf = render_markdown_to_a4_pdf(md).expect("render currency markdown to A4 PDF");
    let (_, page_texts) = open_and_verify_a4_pdf(&pdf);
    let all_text = page_texts.join("\n");
    for literal in ["$5", "$100", "$42"] {
        assert!(
            all_text.contains(literal),
            "PDF text should retain currency literal `{literal}`, got:\n{all_text}"
        );
    }
}

#[test]
fn math_inside_headings_lists_tables_and_blockquotes() {
    let md = concat!(
        "# Heading with $E=mc^2$\n\n",
        "- Bullet with $\\alpha_i^2$\n\n",
        "| Label | Expression |\n",
        "| --- | --- |\n",
        "| Formula | $\\frac{a}{b}$ |\n\n",
        "> Quote with $$\\int_0^1 x\\,dx = \\frac{1}{2}$$\n",
    );

    let html = markdown_to_html(md);
    assert!(
        count_svg_elements(&html) >= 4,
        "expected at least 4 <svg> elements across heading/list/table/blockquote:\n{html}"
    );

    let h1 = slice_between(&html, "<h1>", "</h1>");
    assert!(
        count_svg_elements(h1) >= 1,
        "heading should contain rendered math <svg>, got: {h1}"
    );

    let li = slice_between(&html, "<li>", "</li>");
    assert!(
        count_svg_elements(li) >= 1,
        "list item should contain rendered math <svg>, got: {li}"
    );
    assert!(
        !li.contains("<em>"),
        "list item subscript must not be mangled into <em>: {li}"
    );

    let tbody = slice_between(&html, "<tbody>", "</tbody>");
    assert!(
        count_svg_elements(tbody) >= 1,
        "table body should contain rendered math <svg>, got: {tbody}"
    );

    let quote = slice_between(&html, "<blockquote>", "</blockquote>");
    assert!(
        count_svg_elements(quote) >= 1,
        "blockquote should contain rendered math <svg>, got: {quote}"
    );

    for leak in ["\\alpha", "\\frac", "\\int", "<em>"] {
        assert!(
            !html.contains(leak),
            "unexpected leak `{leak}` in structured Markdown HTML:\n{html}"
        );
    }

    let pdf = render_markdown_to_a4_pdf(md).expect("render structured math markdown to A4 PDF");
    let (doc, _) = open_and_verify_a4_pdf(&pdf);
    let page0 = doc.load_page(0).expect("load page 0");
    let pixmap = render_page_rgb(&page0, RENDER_SCALE);
    let ink = analyze_ink(&pixmap, 0.02, 0.85);
    assert!(
        ink.dark_ink_pixels >= 500,
        "expected substantial body ink in structured math PDF, got {}",
        ink.dark_ink_pixels
    );
}

#[test]
fn comprehensive_scientific_document_renders_visible_ink_on_a4_pdf() {
    let scientific_md = concat!(
        "# Mathematical Physics & Analysis Reference\n\n",
        "## 1. Fundamental Inline Identities\n\n",
        "Relativistic rest energy is given by $E = mc^2$, while orthogonal components satisfy ",
        "$\\alpha^2 + \\beta^2 = \\gamma^2$. For positive reals, the derivative of the square root ",
        "is $f'(x) = \\frac{1}{2\\sqrt{x}}$, and tensor entries obey ",
        "$x_{i,j}^{(k)} \\in \\mathbb{R}^{m \\times n}$.\n\n",
        "## 2. Quadratic Formula\n\n",
        "$$x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n\n",
        "## 3. Incompressible Navier-Stokes Equation\n\n",
        "$$\\rho \\left( \\frac{\\partial \\vec{u}}{\\partial t} + (\\vec{u} \\cdot \\nabla)\\vec{u} \\right) = -\\nabla p + \\mu \\nabla^2 \\vec{u} + \\vec{f}$$\n\n",
        "## 4. Gaussian Integral & Euler's Identity\n\n",
        "$$\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}, \\qquad e^{i\\pi} + 1 = 0$$\n\n",
        "## 5. Exponential Taylor Series & Limit\n\n",
        "$$e^x = \\sum_{n=0}^{\\infty} \\frac{x^n}{n!} = \\lim_{n \\to \\infty} \\left(1 + \\frac{x}{n}\\right)^n$$\n\n",
        "## 6. Piecewise Definition\n\n",
        "$$|x| = \\begin{cases} x & \\text{if } x \\ge 0 \\\\ -x & \\text{if } x < 0 \\end{cases}$$\n\n",
        "## 7. Matrices & Determinants\n\n",
        "$$\\det \\begin{pmatrix} a & b & c \\\\ d & e & f \\\\ g & h & i \\end{pmatrix} = a(ei - fh) - b(di - fg) + c(dh - eg)$$\n\n",
        "$$R_x(\\theta) = \\begin{bmatrix} 1 & 0 & 0 \\\\ 0 & \\cos\\theta & -\\sin\\theta \\\\ 0 & \\sin\\theta & \\cos\\theta \\end{bmatrix}$$\n\n",
        "## 8. Aligned Maxwell Equations\n\n",
        "\\begin{align}\n",
        "\\nabla \\cdot \\mathbf{E} &= \\frac{\\rho}{\\varepsilon_0} \\tag{1} \\\\\n",
        "\\nabla \\times \\mathbf{B} &= \\mu_0 \\mathbf{J} + \\mu_0 \\varepsilon_0 \\frac{\\partial \\mathbf{E}}{\\partial t} \\tag{2}\n",
        "\\end{align}\n\n",
        "## 9. Accents, Radicals & Decorations\n\n",
        "$$\\hat{u}, \\widetilde{A}, \\overline{z_1 + z_2}, \\dot{x}, \\ddot{x}, \\sqrt[3]{\\frac{x+1}{y-1}}, \\boxed{F = ma}$$\n",
    );

    let html = markdown_to_html(scientific_md);
    assert!(
        count_svg_elements(&html) >= 13,
        "expected >= 13 rendered <svg> math blocks/spans in scientific paper, got {}",
        count_svg_elements(&html)
    );

    let pdf =
        render_markdown_to_a4_pdf(scientific_md).expect("render scientific Markdown to A4 PDF");
    let (doc, _) = open_and_verify_a4_pdf(&pdf);
    let total_pages = doc.page_count().expect("page count");

    for page_idx in 0..total_pages {
        let page = doc.load_page(page_idx).expect("load scientific page");
        let pixmap = render_page_rgb(&page, RENDER_SCALE);
        maybe_dump_page_ppm(&format!("page_{}.ppm", page_idx + 1), &pixmap);

        let body_ink = analyze_ink(&pixmap, 0.02, 0.88);
        assert!(
            body_ink.dark_ink_pixels >= 1000,
            "scientific paper page {} must contain substantial rendered ink (got {} dark pixels, {} total ink pixels)",
            page_idx + 1,
            body_ink.dark_ink_pixels,
            body_ink.ink_pixels
        );
    }

    // Math-only Markdown document: ZERO prose text, only display equations.
    // Proves MuPDF actually draws the SVG math paths and glyphs in the upper/middle
    // body area rather than leaving a blank page with only a `1/1` footer.
    let math_only_md = concat!(
        "$$\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n\n",
        "$$\\sum_{n=1}^{\\infty} \\frac{1}{n^2} = \\frac{\\pi^2}{6}$$\n",
    );
    let math_only_pdf =
        render_markdown_to_a4_pdf(math_only_md).expect("render math-only Markdown to A4 PDF");
    let (math_doc, math_texts) = open_and_verify_a4_pdf(&math_only_pdf);
    assert_eq!(
        math_doc.page_count().expect("math-only page count"),
        1,
        "two display equations should fit on a single A4 page"
    );

    let math_page = math_doc.load_page(0).expect("load math-only page 0");
    let math_pixmap = render_page_rgb(&math_page, RENDER_SCALE);
    maybe_dump_page_ppm("math_only_page_1.ppm", &math_pixmap);

    // Restrict strictly to the upper/middle body region (y in 2%..82%), well above the `1/1` footer.
    let body_ink = analyze_ink(&math_pixmap, 0.02, 0.82);
    assert!(
        body_ink.dark_ink_pixels >= 400,
        "math-only A4 page must have hundreds of dark ink pixels in the body region (not blank white!), got {} dark / {} total ink pixels",
        body_ink.dark_ink_pixels,
        body_ink.ink_pixels
    );
    assert!(
        body_ink.width() >= 80 && body_ink.height() >= 40,
        "math-only equations should occupy a substantial bounding box, got {}x{} px",
        body_ink.width(),
        body_ink.height()
    );

    // Verify the generated math-only HTML contains rendered `<svg>` equations with the expected
    // mathematical glyphs (MuPDF embeds inline `<svg>` inside `fz_story` as vector XObjects rather
    // than raw `stext` streams, while pixel rasterization above proves the glyphs actually drew).
    let math_only_html = markdown_to_html(math_only_md);
    assert!(
        count_svg_elements(&math_only_html) >= 2,
        "expected at least 2 <svg> elements in math-only HTML, got:\n{math_only_html}"
    );
    for expected in ["∑", "π", "4", "2", "6"] {
        assert!(
            math_only_html.contains(expected),
            "expected math glyph `{expected}` in rendered SVG HTML:\n{math_only_html}"
        );
    }
    assert!(
        math_texts[0].contains("1/1"),
        "expected `1/1` page footer on math-only A4 PDF, got: {:?}",
        math_texts[0]
    );
}

#[test]
fn malformed_latex_never_panics_and_still_renders_a4_pdf() {
    let deep_braces = format!("${}x{}$", "{".repeat(40), "}".repeat(40));
    let malformed_cases: Vec<(&str, String)> = vec![
        (
            "unclosed brace inside inline math",
            r"$\frac{1}{2$".to_owned(),
        ),
        ("unclosed brace and dollar", r"$\frac{1}{2".to_owned()),
        ("missing \\right delimiter", r"$\left( a + b$".to_owned()),
        ("unknown command", r"$\unknowncmd{x}$".to_owned()),
        ("empty display math", "$$ $$".to_owned()),
        ("empty inline math", "$ $".to_owned()),
        ("moderately nested braces", "${{{{{{x}}}}}}$".to_owned()),
        ("deeply nested braces", deep_braces),
        ("dangling scripts", "$x^ + y_ + ^2$".to_owned()),
        (
            "stray alignment and unclosed env",
            r"\begin{align} a & b \\ c".to_owned(),
        ),
    ];

    let mut combined = String::from("# Malformed LaTeX Stress Test\n\n");
    for (label, snippet) in &malformed_cases {
        let html = markdown_to_html(snippet);
        assert!(
            !html.is_empty(),
            "{label}: markdown_to_html must return non-empty HTML"
        );
        let single_pdf = render_markdown_to_a4_pdf(snippet)
            .unwrap_or_else(|err| panic!("{label}: render_markdown_to_a4_pdf failed: {err}"));
        let _ = open_and_verify_a4_pdf(&single_pdf);

        let _ = writeln!(combined, "- {label}: {snippet}");
    }

    let combined_pdf =
        render_markdown_to_a4_pdf(&combined).expect("render combined malformed LaTeX document");
    let (doc, _) = open_and_verify_a4_pdf(&combined_pdf);
    let page0 = doc.load_page(0).expect("load malformed test page 0");
    let pixmap = render_page_rgb(&page0, 1.5);
    let ink = analyze_ink(&pixmap, 0.02, 0.88);
    assert!(
        ink.dark_ink_pixels >= 200,
        "malformed document should still render readable A4 content"
    );
}

#[test]
fn math_scales_with_markdown_font_size_and_fits_a4_width() {
    // Extra-wide 25-term display equation that exceeds A4 content width if unscaled.
    let mut wide_terms = String::new();
    for k in 1..=25 {
        if k > 1 {
            wide_terms.push_str(" + ");
        }
        let _ = write!(wide_terms, "a_{{{k}}}");
    }
    let wide_md = format!("$${wide_terms} = \\sum_{{k=1}}^{{25}} a_k$$\n");

    let default_style = ReflowStyle::default();
    let wide_12_pdf = render_markdown_to_a4_pdf_with_style(
        &wide_md,
        DEFAULT_MARKDOWN_FONT_SIZE_PT,
        &default_style,
    )
    .expect("render extra-wide equation at 12pt");
    let wide_18_pdf = render_markdown_to_a4_pdf_with_style(&wide_md, 18.0, &default_style)
        .expect("render extra-wide equation at 18pt");

    for (label, pdf) in [("12pt", &wide_12_pdf), ("18pt", &wide_18_pdf)] {
        let (doc, _) = open_and_verify_a4_pdf(pdf);
        let page = doc.load_page(0).expect("load wide equation page 0");
        let pixmap = render_page_rgb(&page, RENDER_SCALE);
        let ink = analyze_ink(&pixmap, 0.02, 0.85);
        assert!(
            ink.dark_ink_pixels >= 300,
            "extra-wide equation at {label} must draw visible ink, got {} dark pixels",
            ink.dark_ink_pixels
        );
        assert!(
            ink.min_x > 4 && ink.max_x + 4 < pixmap.width(),
            "extra-wide equation at {label} must stay within A4 page width ({} px), got ink x={}..{}",
            pixmap.width(),
            ink.min_x,
            ink.max_x
        );
    }

    // Standard-width display equation compared at 10pt vs 18pt to verify font-size scaling.
    let scaling_md = concat!(
        "$$\\frac{x^2 + y^2}{z^2} = \\sum_{k=1}^{n} \\frac{1}{k^2}$$\n\n",
        "$$\\int_0^{\\pi} \\sin(x)\\,dx = 2$$\n",
    );

    let html_10 = markdown_to_html_with_font_size(scaling_md, 10.0);
    let html_18 = markdown_to_html_with_font_size(scaling_md, 18.0);
    assert!(count_svg_elements(&html_10) >= 2);
    assert!(count_svg_elements(&html_18) >= 2);
    assert_ne!(
        html_10, html_18,
        "18pt math SVG output should differ in size from 10pt math SVG output"
    );

    let pdf_10 = render_markdown_to_a4_pdf_with_style(scaling_md, 10.0, &default_style)
        .expect("render scaling equations at 10pt");
    let custom_style = ReflowStyle {
        use_document_css: true,
        user_css: build_reflow_css(Some("Georgia"), None),
        ..ReflowStyle::default()
    };
    let pdf_18 = render_markdown_to_a4_pdf_with_style(scaling_md, 18.0, &custom_style)
        .expect("render scaling equations at 18pt");

    let (doc_10, _) = open_and_verify_a4_pdf(&pdf_10);
    let (doc_18, _) = open_and_verify_a4_pdf(&pdf_18);

    let pix_10 = render_page_rgb(&doc_10.load_page(0).expect("10pt page 0"), RENDER_SCALE);
    let pix_18 = render_page_rgb(&doc_18.load_page(0).expect("18pt page 0"), RENDER_SCALE);

    let ink_10 = analyze_ink(&pix_10, 0.02, 0.85);
    let ink_18 = analyze_ink(&pix_18, 0.02, 0.85);

    assert!(
        ink_18.height() > ink_10.height(),
        "18pt math should render taller than 10pt math ({} px vs {} px)",
        ink_18.height(),
        ink_10.height()
    );
    assert!(
        ink_18.dark_ink_pixels > ink_10.dark_ink_pixels,
        "18pt math should render more dark ink pixels than 10pt math ({} vs {})",
        ink_18.dark_ink_pixels,
        ink_10.dark_ink_pixels
    );
    assert!(
        ink_18.min_x > 4 && ink_18.max_x + 4 < pix_18.width(),
        "18pt math must remain within A4 bounds ({} px), got x={}..{}",
        pix_18.width(),
        ink_18.min_x,
        ink_18.max_x
    );
}

#[test]
fn math_renders_as_native_vector_pdf_text_not_raster_images() {
    let md = concat!(
        "1. At $\\mathrm{Oh} = 0.002$ on 16 cells ($\\Delta x = 0.0625 R_0$), ",
        "the viscous diffusion length ",
        "$\\ell_{v,1} = (\\mathrm{Oh}/(st_\\sigma))^{1/2} \\approx 0.077 R_0 \\approx 1.2\\Delta x$ ",
        "is barely resolved, while `str04oh002_16` shows the sub-Nyquist spectrum.\n\n",
        "$$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$\n",
    );

    let pdf = render_markdown_to_a4_pdf(md).expect("render native vector math PDF");

    // Inline and display math SVGs must be replayed as native vector PDF text + paths,
    // NEVER rasterized into bitmap /Image XObjects inside the PDF.
    let pdf_ascii = String::from_utf8_lossy(&pdf);
    assert!(
        !pdf_ascii.contains("/Subtype/Image") && !pdf_ascii.contains("/Subtype /Image"),
        "math PDF must not rasterize SVG math into /Subtype/Image bitmap XObjects"
    );

    let (doc, page_texts) = open_and_verify_a4_pdf(&pdf);
    let text = &page_texts[0];
    for expected in ["Oh", "0.002", "0.0625", "0.077", "str04oh002_16"] {
        assert!(
            text.contains(expected),
            "native vector math should be selectable PDF text containing `{expected}`, got:\n{text}"
        );
    }

    let page0 = doc.load_page(0).expect("load page 0");
    let pix = render_page_rgb(&page0, RENDER_SCALE);
    maybe_dump_page_ppm("native_vector_math_page_1.ppm", &pix);
    let ink = analyze_ink(&pix, 0.02, 0.85);
    assert!(
        ink.dark_ink_pixels >= 800,
        "expected crisp vector ink for math + prose, got {}",
        ink.dark_ink_pixels
    );
}

#[test]
fn multipage_tables_do_not_paint_stray_header_gray_bars_on_later_pages() {
    let mut md = String::from("# Multi-page table ghost-bar regression\n\n");
    md.push_str("| Col A | Col B | Col C | Col D |\n| --- | --- | --- | --- |\n");
    for i in 1..=8 {
        md.push_str(&format!(
            "| Row {i} | Sections 2.3 and 6.5 | `A` changes to an `m x m` operator with $\\rho_1 / \\rho_2 \\approx 816$ | Keep full state and observed operators distinct. |\n"
        ));
    }
    md.push('\n');
    for p in 1..=10 {
        md.push_str(&format!(
            "Paragraph {p}: filler prose with inline `code_{p}` and math $\\mathrm{{Oh}} = 0.002$ so the document reliably spans at least two ISO A4 pages.\n\n"
        ));
    }
    md.push_str("## Remaining findings\n\n");
    md.push_str("| Priority / status | Location | Finding and consequence | Required change |\n");
    md.push_str("| --- | --- | --- | --- |\n");
    md.push_str("| Major; confirmed formulation inconsistency | Sections 2.3, 3.5 and 6.5, pp. 5-6, 10-11 and 29 | `A` changes from a full-state derivative to an `m x m` operator on selected observations without specifying the observation map or its assumptions. | Introduce separate full-state and observed operators and describe the observed DMD map as an empirical approximation unless closure is established. |\n");

    let pdf = render_markdown_to_a4_pdf(&md).expect("render multipage table PDF");
    let (doc, _) = open_and_verify_a4_pdf(&pdf);
    let page_count = doc.page_count().expect("page count");
    assert!(
        page_count >= 2,
        "regression fixture must span at least 2 pages, got {page_count}"
    );

    for p in 0..page_count {
        let page = doc.load_page(p).expect("load dump page");
        let pix = render_page_rgb(&page, RENDER_SCALE);
        maybe_dump_page_ppm(&format!("regression_page_{}.ppm", p + 1), &pix);
    }

    // Inspect the last page's blank lower region (between y=62% and y=90%, above the centered
    // page-number footer) for stray #eef2f6 horizontal gray bars painted by skipped <th> cells.
    let last_page = doc.load_page(page_count - 1).expect("load last page");
    let pix = render_page_rgb(&last_page, RENDER_SCALE);
    let w = pix.width() as usize;
    let h = pix.height() as usize;
    let samples = pix.samples();
    let stride = pix.stride();
    let components = pix.components();
    let y_start = (h as f32 * 0.62) as usize;
    let y_end = (h as f32 * 0.90) as usize;
    let mut stray_gray_pixels = 0usize;
    for y in y_start..y_end {
        let row_off = y * stride;
        for x in 0..w {
            let off = row_off + x * components;
            let (r, g, b) = (samples[off], samples[off + 1], samples[off + 2]);
            if r < 252 || g < 252 || b < 252 {
                stray_gray_pixels += 1;
            }
        }
    }
    assert_eq!(
        stray_gray_pixels, 0,
        "blank lower region of page {page_count} must have ZERO stray gray header bars (found {stray_gray_pixels} non-white pixels)"
    );
}

#[test]
fn wide_eight_column_markdown_table_never_clips_in_portrait_or_landscape() {
    let md = concat!(
        "# Best Free Open-Source Fonts\n\n",
        "An eight-column comparison table verifying proportional auto-fit in Portrait mode and optional A4 Landscape orientation.\n\n",
        "| # | Font | License | First Release | Latest Version / Update | Vibe & Why People Recommend It | Official Website | Download / Repo |\n",
        "| --- | --- | --- | --- | --- | --- | --- | --- |\n",
        "| 1 | **Inter** | SIL OFL 1.1 | 2017 | v4.1 (Nov 2024) | Ultra-legible UI sans-serif with tall x-height, tabular figures, and optical sizing favored across modern apps. | [rsms.me/inter](https://rsms.me/inter/) | https://github.com/rsms/inter |\n",
        "| 2 | **IBM Plex Sans** | SIL OFL 1.1 | 2017 | v6.4 (2024) | Engineered neo-grotesque balancing warmth and precision for technical documents, tables, and long reports. | [ibm.com/plex](https://www.ibm.com/plex/) | https://github.com/IBM/plex |\n",
        "| 3 | **JetBrains Mono** | SIL OFL 1.1 | 2020 | v2.304 (2024) | Developer-focused monospace with increased letter height, clear punctuation, and optional coding ligatures. | [jetbrains.com/lp/mono](https://www.jetbrains.com/lp/mono/) | https://github.com/JetBrains/JetBrainsMono |\n",
        "| 4 | **Libertinus Serif** | SIL OFL 1.1 | 2016 | v7.051 (2024) | Warm transitional serif with dedicated optical sizes for academic papers, essays, and book typography. | [alerque.github.io](https://github.com/alerque/libertinus) | https://github.com/alerque/libertinus |\n",
        "| 5 | **Atkinson Hyperlegible** | SIL OFL 1.1 | 2019 | Next (2025) | Designed by Braille Institute with unambiguous letterforms to maximize character recognition at small sizes. | [brailleinstitute.org](https://www.brailleinstitute.org/freefont/) | https://github.com/googlefonts/atkinson-hyperlegible-next |\n",
    );

    let expected_col8_tokens = [
        "Download/Repo",
        "github.com/rsms/inter",
        "github.com/IBM/plex",
        "github.com/JetBrains/JetBrainsMono",
        "github.com/alerque/libertinus",
        "github.com/googlefonts/atkinson-hyperlegible-next",
    ];

    // Option 1 (default): A4 Portrait with zero right-edge clipping.
    let portrait_pdf = render_markdown_to_a4_pdf(md).expect("render wide 8-col table in Portrait");
    let (portrait_doc, portrait_texts) = open_and_verify_a4_pdf(&portrait_pdf);
    for p in 0..portrait_doc.page_count().expect("portrait pages") {
        let page = portrait_doc.load_page(p).expect("load portrait page");
        let layout = page.text(None).expect("portrait stext").layout();
        for line in &layout.lines {
            let text: String = layout.chars[line.chars.clone()]
                .iter()
                .map(|c| c.c)
                .collect();
            assert!(
                line.bbox.x1 <= A4_WIDTH_PT - 50.0,
                "portrait wide table line overflowed right edge on page {}: bbox={:?}, text={text:?}",
                p + 1,
                line.bbox
            );
        }
        let pix = render_page_rgb(&page, RENDER_SCALE);
        maybe_dump_page_ppm(&format!("wide_table_portrait_page_{}.ppm", p + 1), &pix);
        // Right margin strip (last 40 pt on the right edge) must remain pure white (zero clipped ink).
        let right_strip_x0 = ((A4_WIDTH_PT - 40.0) * RENDER_SCALE) as usize;
        let samples = pix.samples();
        let stride = pix.stride();
        let components = pix.components();
        let mut right_margin_ink = 0usize;
        for y in 0..(pix.height() as usize) {
            let row_off = y * stride;
            for x in right_strip_x0..(pix.width() as usize) {
                let off = row_off + x * components;
                if samples[off] < 245 || samples[off + 1] < 245 || samples[off + 2] < 245 {
                    right_margin_ink += 1;
                }
            }
        }
        assert_eq!(
            right_margin_ink,
            0,
            "portrait wide table painted {right_margin_ink} non-white pixels inside the right margin on page {}",
            p + 1
        );
    }
    let normalize_wrapped = |s: &str| -> String {
        s.chars()
            .filter(|c| {
                !c.is_whitespace() && !matches!(*c, '-' | '\u{2010}' | '\u{2011}' | '\u{00ad}')
            })
            .collect()
    };
    let portrait_compact = normalize_wrapped(&portrait_texts.join(""));
    for token in expected_col8_tokens {
        assert!(
            portrait_compact.contains(&normalize_wrapped(token)),
            "8th column token `{token}` missing in Portrait output:\n{}",
            portrait_texts.join("\n")
        );
    }

    // Option 2 (opt-in setting): A4 Landscape with zero right-edge clipping and wider columns.
    let landscape_style = ReflowStyle {
        markdown_landscape_wide_tables: true,
        ..ReflowStyle::default()
    };
    let landscape_pdf =
        render_markdown_to_a4_pdf_with_style(md, DEFAULT_MARKDOWN_FONT_SIZE_PT, &landscape_style)
            .expect("render wide 8-col table in Landscape");
    let landscape_doc =
        Document::from_bytes(&landscape_pdf, "application/pdf").expect("open Landscape PDF");
    let landscape_total = landscape_doc.page_count().expect("landscape page count");
    assert!(landscape_total >= 1);
    let mut landscape_texts = Vec::with_capacity(landscape_total);
    for p in 0..landscape_total {
        let page = landscape_doc.load_page(p).expect("load landscape page");
        let bounds = page.bounds().expect("landscape bounds");
        assert!(
            (bounds.width() - A4_HEIGHT_PT).abs() < 1.0
                && (bounds.height() - A4_WIDTH_PT).abs() < 1.0,
            "page {} must be A4 Landscape ({A4_HEIGHT_PT}x{A4_WIDTH_PT} pt), got {}x{} pt",
            p + 1,
            bounds.width(),
            bounds.height()
        );
        let stext = page.text(None).expect("landscape stext");
        let layout = stext.layout();
        for line in &layout.lines {
            let text: String = layout.chars[line.chars.clone()]
                .iter()
                .map(|c| c.c)
                .collect();
            assert!(
                line.bbox.x1 <= A4_HEIGHT_PT - 50.0,
                "landscape wide table line overflowed right edge on page {}: bbox={:?}, text={text:?}",
                p + 1,
                line.bbox
            );
        }
        let page_text = stext.text().expect("landscape text");
        let expected_footer = format!("{}/{landscape_total}", p + 1);
        assert!(
            page_text.contains(&expected_footer),
            "landscape page {} footer must contain `{expected_footer}`",
            p + 1
        );
        landscape_texts.push(page_text);

        let pix = render_page_rgb(&page, RENDER_SCALE);
        maybe_dump_page_ppm(&format!("wide_table_landscape_page_{}.ppm", p + 1), &pix);
        let right_strip_x0 = ((A4_HEIGHT_PT - 40.0) * RENDER_SCALE) as usize;
        let samples = pix.samples();
        let stride = pix.stride();
        let components = pix.components();
        let mut right_margin_ink = 0usize;
        for y in 0..(pix.height() as usize) {
            let row_off = y * stride;
            for x in right_strip_x0..(pix.width() as usize) {
                let off = row_off + x * components;
                if samples[off] < 245 || samples[off + 1] < 245 || samples[off + 2] < 245 {
                    right_margin_ink += 1;
                }
            }
        }
        assert_eq!(
            right_margin_ink,
            0,
            "landscape wide table painted {right_margin_ink} non-white pixels inside the right margin on page {}",
            p + 1
        );
    }
    let landscape_compact = normalize_wrapped(&landscape_texts.join(""));
    for token in expected_col8_tokens {
        assert!(
            landscape_compact.contains(&normalize_wrapped(token)),
            "8th column token `{token}` missing in Landscape output:\n{}",
            landscape_texts.join("\n")
        );
    }

    // Non-wide document remains A4 Portrait even with markdown_landscape_wide_tables enabled.
    let non_wide_md =
        "# Portrait Check\n\n| Column A | Column B |\n| --- | --- |\n| Alpha | Beta |\n";
    let non_wide_pdf = render_markdown_to_a4_pdf_with_style(
        non_wide_md,
        DEFAULT_MARKDOWN_FONT_SIZE_PT,
        &landscape_style,
    )
    .expect("render non-wide markdown with landscape option enabled");
    let _ = open_and_verify_a4_pdf(&non_wide_pdf);
}

fn count_font_file_refs(pdf: &[u8]) -> usize {
    pdf.windows(9).filter(|w| *w == b"/FontFile").count()
}

#[test]
fn chunked_markdown_deduplicates_embedded_fonts_and_preserves_text() {
    let mut md = String::with_capacity(140 * 1024);
    for section in 1..=140 {
        let _ = writeln!(
            md,
            "## Section {section}\n\nLet $X_{section}$ be a topological space with $\\pi_1(X_{section}, x_0) \\cong \\mathbb{{Z}}$ and homology $H_n(X_{section}; \\mathbb{{Z}})$.\n"
        );
        let _ = writeln!(
            md,
            "$$\\sum_{{k=0}}^{{n}} (-1)^k \\operatorname{{rank}} C_k(X_{section}) = \\chi(X_{section})$$\n"
        );
        for para in 1..=3 {
            let _ = writeln!(
                md,
                "Paragraph {section}.{para}: continuous maps $f: S^n \\to X_{section}$ induce homomorphisms $f_*: H_n(S^n) \\to H_n(X_{section})$ preserving exactness across **bold** and *italic* prose.\n"
            );
        }
    }
    assert!(
        md.len() > 60 * 1024,
        "test doc must trigger multi-chunk path"
    );
    let style = ReflowStyle::default();
    let pdf = render_markdown_to_a4_pdf_with_style(&md, DEFAULT_MARKDOWN_FONT_SIZE_PT, &style)
        .expect("render multi-chunk markdown");

    let font_files = count_font_file_refs(&pdf);
    assert!(
        font_files <= 6,
        "multi-chunk merge must deduplicate embedded fonts instead of copying them per chunk (got {font_files} FontFile refs, PDF size {} bytes)",
        pdf.len()
    );

    let doc = Document::from_bytes(&pdf, "application/pdf").expect("open merged pdf");
    let total = doc.page_count().expect("page count");
    assert!(total >= 15, "expected at least 15 pages, got {total}");
    for p in [0, total / 2, total - 1] {
        let page = doc.load_page(p).expect("load page");
        let text = page.text(None).expect("stext").text().expect("text");
        let footer = format!("{}/{}", p + 1, total);
        assert!(
            text.contains(&footer),
            "page {} missing footer `{footer}`",
            p + 1
        );
        let pix = render_page_rgb(&page, 1.0);
        let ink = analyze_ink(&pix, 0.05, 0.90);
        assert!(
            ink.ink_pixels > 500,
            "page {} rendered blank ({} ink pixels)",
            p + 1,
            ink.ink_pixels
        );
    }
}

#[cfg(windows)]
fn process_memory_mb() -> (f64, f64, f64) {
    #[repr(C)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }
    let mut c = ProcessMemoryCountersEx {
        cb: core::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok == 0 {
        return (0.0, 0.0, 0.0);
    }
    const MIB: f64 = 1_048_576.0;
    (
        c.working_set_size as f64 / MIB,
        c.peak_working_set_size as f64 / MIB,
        c.peak_pagefile_usage as f64 / MIB,
    )
}

#[cfg(not(windows))]
fn process_memory_mb() -> (f64, f64, f64) {
    (0.0, 0.0, 0.0)
}

#[test]
#[ignore = "local benchmark against optional >1MB Markdown corpus (set ECCLESIA_MATH_CORPUS_DIR)"]
fn bench_large_markdown_corpus_memory_and_scroll() {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use ecclesia_core::markdown_pdf::{
        CachedMarkdownPdf, render_markdown_full_progressive_source_with_style,
        render_markdown_preview_with_style, try_cached_markdown_pdf_source,
    };

    let Some(dir) = std::env::var_os("ECCLESIA_MATH_CORPUS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        eprintln!("skipping benchmark: ECCLESIA_MATH_CORPUS_DIR is not set");
        return;
    };
    let cold_nonce = format!(
        "/* bench-cold-{} */",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let profiles: [(&str, f32, Option<&str>, Option<&str>); 2] = [
        ("default-12pt", DEFAULT_MARKDOWN_FONT_SIZE_PT, None, None),
        (
            "EcclesiaCMMath-11pt",
            11.0,
            Some("Ecclesia CM Math"),
            Some("Ecclesia CM Math"),
        ),
    ];
    for (profile_name, size, body_font, math_font) in profiles {
        for name in ["0435.md", "0263.md"] {
            let path = dir.join(name);
            if !path.exists() {
                eprintln!("skipping missing benchmark file: {}", path.display());
                continue;
            }
            let markdown = fs::read_to_string(&path).expect("read corpus md");
            let mut css = String::new();
            if let Some(bf) = body_font {
                let _ = writeln!(
                    css,
                    "body {{ font-family: \"{bf}\", serif !important; text-align: justify !important; }}"
                );
            }
            css.push_str(&cold_nonce);
            let style = ReflowStyle {
                font_family: body_font.map(str::to_owned),
                markdown_math_font_family: math_font.map(str::to_owned),
                user_css: Some(css),
                ..ReflowStyle::default()
            };

            let (ws0, peak0, commit0) = process_memory_mb();
            let t0 = Instant::now();
            let preview = render_markdown_preview_with_style(&markdown, size, &style)
                .expect("stage-1 preview");
            let preview_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let preview_pages = Document::from_bytes(&preview.preview_pdf, "markdown.pdf")
                .expect("open preview")
                .page_count()
                .expect("preview pages");
            let (ws1, peak1, commit1) = process_memory_mb();

            let cancel = AtomicBool::new(false);
            let t_full = Instant::now();
            let mut milestone_info = None;
            let source = render_markdown_full_progressive_source_with_style(
                &markdown,
                size,
                &style,
                Some(preview.chunk0_raw_pdf),
                &cancel,
                |ms| {
                    let elapsed_ms = t_full.elapsed().as_secs_f64() * 1000.0;
                    let pages = ms
                        .open_mupdf()
                        .expect("open milestone")
                        .page_count()
                        .expect("ms pages");
                    let (wsm, peakm, commitm) = process_memory_mb();
                    eprintln!(
                        "  [{name}|{profile_name}] milestone: {:.0}ms pages={} ws={:.1}MB peak_ws={:.1}MB peak_commit={:.1}MB",
                        elapsed_ms, pages, wsm, peakm, commitm
                    );
                    milestone_info = Some((elapsed_ms, pages));
                },
            )
            .expect("full progressive")
            .expect("not cancelled");
            let full_ms = t_full.elapsed().as_secs_f64() * 1000.0;
            let (ws2, peak2, commit2) = process_memory_mb();

            let (pdf_bytes_len, font_files, is_file_backed) = match &source {
                CachedMarkdownPdf::File(p) => {
                    let raw = fs::read(p).expect("read cached pdf");
                    (raw.len(), count_font_file_refs(&raw), true)
                }
                CachedMarkdownPdf::Bytes(b) => (b.len(), count_font_file_refs(b), false),
            };

            // Measure cached reopen speed
            let t_reopen = Instant::now();
            let cached =
                try_cached_markdown_pdf_source(&markdown, size, &style).expect("cache hit");
            let doc = cached.open_mupdf().expect("open cached");
            let total_pages = doc.page_count().expect("page count");
            let reopen_ms = t_reopen.elapsed().as_secs_f64() * 1000.0;

            // Simulate scrolling across 150 pages evenly distributed from first to last page
            let mut page_times_ms = Vec::with_capacity(150);
            let step = (total_pages / 150).max(1);
            let t_scroll = Instant::now();
            for p in (0..total_pages).step_by(step) {
                let tp = Instant::now();
                let page = doc.load_page(p).expect("load page");
                let dl = page.display_list(None).expect("display list");
                let _pix = dl
                    .render(&Matrix::scale(1.25, 1.25), Background::White)
                    .expect("render page");
                page_times_ms.push(tp.elapsed().as_secs_f64() * 1000.0);
            }
            let scroll_total_ms = t_scroll.elapsed().as_secs_f64() * 1000.0;
            page_times_ms.sort_by(f64::total_cmp);
            let p50 = page_times_ms[page_times_ms.len() / 2];
            let p95 = page_times_ms[(page_times_ms.len() * 95) / 100];
            let (ws3, peak3, commit3) = process_memory_mb();

            eprintln!(
                "[{name}|{profile_name}] md={:.2}MB chunks={} preview={:.0}ms ({}p) milestone={:?} full={:.0}ms pdf={:.2}MB font_files={} file_backed={} pages={} reopen={:.1}ms scroll({}p)={:.0}ms (p50={:.1}ms p95={:.1}ms)",
                markdown.len() as f64 / 1_048_576.0,
                preview.chunks_count,
                preview_ms,
                preview_pages,
                milestone_info,
                full_ms,
                pdf_bytes_len as f64 / 1_048_576.0,
                font_files,
                is_file_backed,
                total_pages,
                reopen_ms,
                page_times_ms.len(),
                scroll_total_ms,
                p50,
                p95
            );
            eprintln!(
                "[{name}|{profile_name}] MEM(MB): start(ws={:.1} peak={:.1} commit={:.1}) -> preview(ws={:.1} peak={:.1} commit={:.1}) -> full(ws={:.1} peak={:.1} commit={:.1}) -> scroll(ws={:.1} peak={:.1} commit={:.1})",
                ws0, peak0, commit0, ws1, peak1, commit1, ws2, peak2, commit2, ws3, peak3, commit3
            );
            assert!(
                font_files <= 12,
                "{name}|{profile_name}: expected <= 12 deduplicated FontFile refs, got {font_files}"
            );
            assert!(
                pdf_bytes_len < 30 * 1024 * 1024,
                "{name}|{profile_name}: expected deduplicated PDF < 30 MB, got {:.2} MB",
                pdf_bytes_len as f64 / 1_048_576.0
            );
        }
    }
}
