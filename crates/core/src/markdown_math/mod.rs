//! Self-contained LaTeX math parser and TeX box-model vector SVG typesetter for EcclesiaPDF's
//! Markdown-to-A4-PDF renderer.
//!
//! Renders inline (`$...$`, `\(...\)`) and display (`$$...$$`, `\[...\]`, `equation`/`align`
//! environments, and `math`/`latex`/`tex` fenced blocks) LaTeX mathematics into crisp,
//! baseline-aligned `<svg>` vector markup consumed directly by MuPDF's `fz_story` engine.

mod layout;
mod parser;
mod symbols;

/// Default maximum width in points for display-mode equations on ISO A4 pages with margins.
pub const DEFAULT_DISPLAY_MAX_WIDTH_PT: f32 = 475.0;

/// Parses `latex` and renders it as an inline, baseline-aligned vector `<svg>` element at
/// `font_size_pt` points.
#[must_use]
pub fn render_inline_math_svg(latex: &str, font_size_pt: f32) -> String {
    render_inline_math_svg_with_font(latex, font_size_pt, None)
}

/// Parses `latex` and renders it as an inline, baseline-aligned vector `<svg>` element at
/// `font_size_pt` points, optionally preferring the installed system font `math_font_family`
/// (`None` falls back to the default built-in `serif` math typography).
#[must_use]
pub fn render_inline_math_svg_with_font(
    latex: &str,
    font_size_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let ast = parser::parse_latex(latex);
    layout::render_inline_svg(&ast, font_size_pt, math_font_family)
}

/// Parses `latex` and renders it as a centered block `<div class="math-block"><svg>...</svg></div>`
/// at `font_size_pt` points, smoothly scaling down if its natural width exceeds `max_width_pt`.
#[must_use]
pub fn render_display_math_svg(latex: &str, font_size_pt: f32, max_width_pt: f32) -> String {
    render_display_math_svg_with_font(latex, font_size_pt, max_width_pt, None)
}

/// Parses `latex` and renders it as a centered block `<div class="math-block"><svg>...</svg></div>`
/// at `font_size_pt` points, scaling to `max_width_pt` and optionally preferring the installed
/// system font `math_font_family` (`None` falls back to the default built-in `serif` math font).
#[must_use]
pub fn render_display_math_svg_with_font(
    latex: &str,
    font_size_pt: f32,
    max_width_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let ast = parser::parse_latex(latex);
    layout::render_display_svg(&ast, font_size_pt, max_width_pt, math_font_family)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_svg_fragment(svg: &str) {
        assert!(svg.contains("<svg "), "missing <svg> start: {svg}");
        assert!(svg.contains("</svg>"), "missing </svg> end: {svg}");
        assert!(!svg.contains("NaN"), "SVG must never contain NaN: {svg}");
        assert!(
            !svg.contains("infpt"),
            "SVG must never contain infpt: {svg}"
        );
    }

    #[test]
    fn inline_math_emits_baseline_aligned_svg() {
        let svg = render_inline_math_svg(r"x^2 + y^2 = r^2", 12.0);
        assert_valid_svg_fragment(&svg);
        assert!(
            svg.contains("vertical-align:-"),
            "inline SVG should carry negative vertical-align depth: {svg}"
        );
        assert!(
            svg.contains("font-style=\"italic\""),
            "variables should render in math italic: {svg}"
        );
        assert!(
            svg.contains("fill=\"#1c1f24\""),
            "text elements should specify explicit fill: {svg}"
        );
    }

    #[test]
    fn display_quadratic_formula_renders_fraction_and_radical() {
        let svg = render_display_math_svg(
            r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&svg);
        assert!(svg.starts_with("<div class=\"math-block\"><svg "));
        assert!(svg.ends_with("</svg></div>"));
        assert!(svg.contains("<line "), "fraction bar line expected: {svg}");
        assert!(svg.contains("<path "), "radical path expected: {svg}");
    }

    #[test]
    fn display_sum_and_integral_render_cleanly() {
        let sum_svg = render_display_math_svg(
            r"\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&sum_svg);
        assert!(sum_svg.contains('∑') || sum_svg.contains("&#"));

        let int_svg = render_display_math_svg(
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&int_svg);
        assert!(int_svg.contains('∫'));
    }

    #[test]
    fn matrices_cases_and_aligned_environments_render_delimiters() {
        let pmat = render_display_math_svg(
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&pmat);
        assert!(
            pmat.contains("<path "),
            "pmatrix delimiters expected: {pmat}"
        );

        let cases = render_display_math_svg(
            r"|x| = \begin{cases} x & \text{if } x \ge 0 \\ -x & \text{if } x < 0 \end{cases}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&cases);
        assert!(cases.contains("<path "), "cases brace expected: {cases}");
        assert!(cases.contains("if "), "text run expected: {cases}");
    }

    #[test]
    fn accents_styles_colors_and_boxed_are_supported_and_safe() {
        let svg = render_display_math_svg(
            r"\boxed{\hat{x} + \vec{v} + \overline{AB} + \dot{q} + \mathbb{R} + \textcolor{blue}{z}}",
            12.0,
            DEFAULT_DISPLAY_MAX_WIDTH_PT,
        );
        assert_valid_svg_fragment(&svg);
        assert!(svg.contains("<rect "), "boxed rect expected: {svg}");
        assert!(
            svg.contains("<circle "),
            "dot accent circle expected: {svg}"
        );
        assert!(
            svg.contains("fill=\"blue\""),
            "safe named color expected: {svg}"
        );

        // Unsafe color strings must never inject raw XML attributes.
        let injected = render_inline_math_svg(r#"\textcolor{red" onload="evil}{x}"#, 12.0);
        assert_valid_svg_fragment(&injected);
        assert!(!injected.contains("onload"));
    }

    #[test]
    fn wide_display_equation_scales_to_fit_max_width() {
        let wide = r"a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7 + a_8 + a_9 + a_{10} + a_{11} + a_{12} + a_{13} + a_{14} + a_{15} = 0";
        let svg = render_display_math_svg(wide, 14.0, 120.0);
        assert_valid_svg_fragment(&svg);
        assert!(
            svg.contains("width=\"120.00pt\""),
            "wide equation should clamp display width to max_width_pt: {svg}"
        );
    }

    #[test]
    fn empty_and_deeply_nested_inputs_never_panic() {
        assert_valid_svg_fragment(&render_inline_math_svg("", 12.0));
        assert_valid_svg_fragment(&render_display_math_svg("   ", 12.0, 475.0));

        let mut nested = String::new();
        for _ in 0..80 {
            nested.push_str(r"\sqrt{");
        }
        nested.push('x');
        for _ in 0..80 {
            nested.push('}');
        }
        assert_valid_svg_fragment(&render_inline_math_svg(&nested, 12.0));
    }
}
