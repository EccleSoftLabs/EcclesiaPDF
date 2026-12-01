//! Renders Markdown (`.md`, `.markdown`) files as paginated ISO A4 (`595.28 × 841.89 pt`) PDF
//! documents with clean configurable document typography (default `12 pt`) and centered `1/n` page
//! numbers on every page.

use std::fmt::Write as _;
use std::path::Path;

use ecclesia_mupdf::{ReflowStyle, Result, html_to_a4_pdf};

use crate::markdown_math::{
    DEFAULT_DISPLAY_MAX_WIDTH_PT, render_display_math_svg, render_inline_math_svg,
};

/// Maximum rendered width in points for display math blocks inside ISO A4 margins.
const MAX_MATH_WIDTH_PT: f32 = DEFAULT_DISPLAY_MAX_WIDTH_PT;

/// Default body font size in points for rendered Markdown PDF documents.
pub const DEFAULT_MARKDOWN_FONT_SIZE_PT: f32 = 12.0;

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
    font-size: 0.88em;
    background-color: #f1f3f6;
    color: #1f2328;
    padding: 1pt 3pt;
    overflow-wrap: break-word;
}
pre {
    font-family: "Consolas", "Courier New", monospace;
    font-size: 0.82em;
    line-height: 1.42;
    background-color: #f4f6f8;
    border: 0.6pt solid #dce1e8;
    padding: 8pt 10pt;
    margin: 8pt 0 10pt 0;
    white-space: pre-wrap;
    overflow-wrap: break-word;
}
pre code {
    background-color: transparent;
    padding: 0;
    font-size: 1em;
    white-space: pre-wrap;
    overflow-wrap: break-word;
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

/// Renders UTF-8 Markdown source into a multi-page A4 PDF (`595.28 × 841.89 pt`) at `font_size`
/// points (clamped to `8.0..=32.0`) with centered `1/n` page footers and optional user CSS /
/// font-family overrides from `style`.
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
    let body = markdown_to_html_with_font_size(markdown, size);
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body>{body}</body></html>"
    );
    let clean_html = html.replace('\0', "");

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
    let clean_css = css.replace('\0', "");

    html_to_a4_pdf(&clean_html, &clean_css, size)
}

/// Converts GFM Markdown source to clean semantic HTML suitable for MuPDF's story layout engine
/// at the default body font size ([`DEFAULT_MARKDOWN_FONT_SIZE_PT`]).
#[must_use]
pub fn markdown_to_html(markdown: &str) -> String {
    markdown_to_html_with_font_size(markdown, DEFAULT_MARKDOWN_FONT_SIZE_PT)
}

/// Converts GFM Markdown source (including inline and display LaTeX mathematics rendered as vector
/// SVGs) to clean semantic HTML calibrated to `font_size` points.
#[must_use]
pub fn markdown_to_html_with_font_size(markdown: &str, font_size: f32) -> String {
    let size = clamp_markdown_font_size(font_size);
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
                    render_display_math_svg(&code, size, MAX_MATH_WIDTH_PT)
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
                render_display_math_svg(&expr, size, MAX_MATH_WIDTH_PT)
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
                render_display_math_svg(&expr, size, MAX_MATH_WIDTH_PT)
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
                render_display_math_svg(&buf, size, MAX_MATH_WIDTH_PT)
            );
            continue;
        }

        // ATX Heading (# .. ######)
        if let Some((level, title)) = parse_atx_heading(line) {
            let _ = writeln!(out, "<h{level}>{}</h{level}>", render_inline(title, size));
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
            let inner = markdown_to_html_with_font_size(&quote_lines.join("\n"), size);
            let _ = writeln!(out, "<blockquote>{inner}</blockquote>");
            continue;
        }

        // GFM Table (header row + separator row)
        if i + 1 < lines.len() && line.contains('|') && is_table_separator(lines[i + 1]) {
            let headers = split_table_row(line);
            i += 2;
            out.push_str("<table><thead><tr>");
            for cell in &headers {
                let _ = write!(out, "<th>{}</th>", render_inline(cell, size));
            }
            out.push_str("</tr></thead><tbody>\n");
            while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
                let cells = split_table_row(lines[i]);
                out.push_str("<tr>");
                for col in 0..headers.len().max(cells.len()) {
                    let cell = cells.get(col).map_or("", String::as_str);
                    let _ = write!(out, "<td>{}</td>", render_inline(cell, size));
                }
                out.push_str("</tr>\n");
                i += 1;
            }
            out.push_str("</tbody></table>\n");
            continue;
        }

        // Unordered list (-, *, +)
        if parse_ul_item(line).is_some() {
            out.push_str("<ul>\n");
            while i < lines.len() {
                if let Some(item) = parse_ul_item(lines[i]) {
                    let item_html = render_list_item(item, size);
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
                    let item_html = render_list_item(item, size);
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
            let _ = writeln!(out, "<h{level}>{}</h{level}>", render_inline(trimmed, size));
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
            let _ = writeln!(out, "<p>{}</p>", render_inline(&joined, size));
        }
    }

    if out.is_empty() {
        out.push_str("<p>&nbsp;</p>\n");
    }
    out
}

fn render_list_item(item: &str, font_size: f32) -> String {
    if let Some(rest) = item
        .strip_prefix("[x] ")
        .or_else(|| item.strip_prefix("[X] "))
    {
        format!("&#9745; {}", render_inline(rest, font_size))
    } else if let Some(rest) = item.strip_prefix("[ ] ") {
        format!("&#9744; {}", render_inline(rest, font_size))
    } else {
        render_inline(item, font_size)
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
fn render_inline(input: &str, font_size: f32) -> String {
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
                out.push_str(&render_inline_math_svg(inner, font_size));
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
                out.push_str(&render_inline_math_svg(inner, font_size));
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
                out.push_str(&render_display_math_svg(
                    inner,
                    font_size,
                    MAX_MATH_WIDTH_PT,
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
            out.push_str(&render_inline_math_svg(inner, font_size));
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
                        render_inline(inner, font_size)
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
                    let _ = write!(out, "<strong>{}</strong>", render_inline(inner, font_size));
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
                let _ = write!(out, "<del>{}</del>", render_inline(inner, font_size));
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
                let _ = write!(out, "<em>{}</em>", render_inline(inner, font_size));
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
                    render_inline(label, font_size)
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
    use ecclesia_mupdf::{A4_HEIGHT_PT, A4_WIDTH_PT, Document, build_reflow_css};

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
}
