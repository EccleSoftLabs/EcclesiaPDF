//! Two-phase true PDF redaction and independent MuPDF verification (plan O.7, §14.3, D3, D4).
//!
//! Phase 1 marks regions manually or by pattern search ([`RedactionPattern`]).
//! Phase 2 ([`apply_redactions`]) delegates to MuPDF 1.28.5 (`pdf_redact_page`) through the C shim
//! to permanently strip underlying text, vector, and image operators inside marked rectangles,
//! scrub metadata/XMP/attachments/hidden layers/annots/forms as configured, rewrite the entire PDF
//! non-incrementally with full garbage collection, and verify via [`verify_redaction`] that no
//! redacted string remains extractable.

use std::collections::BTreeMap;

use ecclesia_mupdf::{
    Document, PageRect, RedactionFlags, RedactionSpec, TextLayout, pdf_info_entries,
    redact_pdf_bytes,
};

use crate::page_ops::pdf_doc::PdfDocError;

/// Result alias for redaction operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

/// Whether solid redaction boxes are drawn over redacted areas (plan O.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum RedactionBoxStyle {
    /// Draw opaque solid boxes (default black) over redacted areas.
    #[default]
    SolidFill,
    /// Strip underlying content without painting an opaque rectangle.
    NoOverlayBox,
}

/// Whether metadata, attachments, or form values are scrubbed during redaction (plan O.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ScrubMode {
    /// Remove matching items.
    #[default]
    Scrub,
    /// Leave untouched.
    Keep,
}

/// Case sensitivity for redaction pattern matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PatternCase {
    /// Case-sensitive match.
    Sensitive,
    /// ASCII case-insensitive match.
    #[default]
    Insensitive,
}

/// Pattern preset for automatic redaction marking (plan O.7).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RedactionPattern {
    /// Exact literal phrase.
    Literal {
        /// Text to search for.
        text: String,
        /// Case sensitivity.
        case: PatternCase,
    },
    /// US Social Security Number (dashed `DDD-DD-DDDD` or undashed 9 digits).
    Ssn,
    /// Email address (`local@domain.tld`).
    Email,
    /// Payment card number (13 to 19 digits with optional `-` or space separators).
    CreditCard,
    /// Phone number (`+1 (555) 123-4567` / `555-123-4567`).
    Phone,
}

/// Phase-1 redaction mark queued for review before permanent application (plan O.7).
#[derive(Debug, Clone, PartialEq)]
pub struct RedactionMark {
    /// Unique mark identifier.
    pub id: String,
    /// Zero-based page index.
    pub page: usize,
    /// Redaction rectangle in top-down page coordinates (points).
    pub rect: PageRect,
    /// Optional forbidden string associated with this mark for post-apply verification.
    pub expected_removed_text: Option<String>,
    /// Box fill RGB in `0.0..=1.0`.
    pub fill_color: [f32; 3],
}

/// Phase-2 redaction application policy (plan O.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedactionOptions {
    /// Whether to draw solid fill boxes over redacted rectangles.
    pub box_style: RedactionBoxStyle,
    /// Whether to strip text operators inside redaction rectangles.
    pub redact_text: ScrubMode,
    /// Whether to strip vector path/fill operators inside redaction rectangles.
    pub redact_vectors: ScrubMode,
    /// Whether to strip image pixels/invocations inside redaction rectangles.
    pub redact_images: ScrubMode,
    /// Whether to scrub `/Info` and XMP `/Metadata`.
    pub scrub_metadata: ScrubMode,
    /// Whether to scrub `/EmbeddedFiles` attachments.
    pub scrub_attachments: ScrubMode,
    /// Whether to scrub `/OCProperties` hidden layers.
    pub scrub_hidden_layers: ScrubMode,
    /// Whether to scrub `/Annots` overlapping redaction rectangles.
    pub scrub_overlapping_annots: ScrubMode,
    /// Whether to scrub `/AcroForm` field values overlapping redaction rectangles.
    pub scrub_overlapping_forms: ScrubMode,
}

impl Default for RedactionOptions {
    fn default() -> Self {
        Self {
            box_style: RedactionBoxStyle::SolidFill,
            redact_text: ScrubMode::Scrub,
            redact_vectors: ScrubMode::Scrub,
            redact_images: ScrubMode::Scrub,
            scrub_metadata: ScrubMode::Scrub,
            scrub_attachments: ScrubMode::Scrub,
            scrub_hidden_layers: ScrubMode::Scrub,
            scrub_overlapping_annots: ScrubMode::Scrub,
            scrub_overlapping_forms: ScrubMode::Scrub,
        }
    }
}

/// One hit found during post-redaction verification (plan O.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationHit {
    /// Where the hit was found (`"page:0"`, `"metadata:Info"`, etc.).
    pub location: String,
    /// Matched secret string or pattern label.
    pub matched: String,
}

/// Verification report returned by [`verify_redaction`] (plan O.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionVerification {
    /// Number of pages checked in the reopened MuPDF document.
    pub pages_checked: usize,
    /// Number of non-empty verification targets actually checked.
    pub targets_checked: usize,
    /// Remaining hits that failed redaction; empty means zero leaks were found.
    pub remaining_hits: Vec<VerificationHit>,
}

impl RedactionVerification {
    /// Returns `true` only when at least one non-empty target was checked and zero forbidden
    /// strings or patterns were found anywhere in the reopened PDF.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.targets_checked > 0 && self.remaining_hits.is_empty()
    }
}

struct MappedChar {
    byte_start: usize,
    byte_end: usize,
    line_idx: usize,
    char_in_line: usize,
    rect: PageRect,
}

struct DroppedHyphen {
    byte_boundary: usize,
    line_idx: usize,
    char_in_line: usize,
    rect: PageRect,
}

struct PageTextMap {
    text: String,
    chars: Vec<MappedChar>,
    dropped_hyphens: Vec<DroppedHyphen>,
}

fn union_rect(a: PageRect, b: PageRect) -> PageRect {
    PageRect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

fn build_page_text_map(layout: &TextLayout) -> PageTextMap {
    let mut text = String::with_capacity(layout.chars.len() + layout.lines.len());
    let mut chars = Vec::with_capacity(layout.chars.len());
    let mut dropped_hyphens = Vec::new();
    // Tracks `(block_index, prev_line_joined_soft_hyphen)` for the last non-empty line emitted.
    let mut prev_line: Option<(usize, bool)> = None;

    for (line_idx, line) in layout.lines.iter().enumerate() {
        let Some(line_chars) = layout.chars.get(line.chars.clone()) else {
            continue;
        };
        if line_chars.is_empty() {
            continue;
        }

        if let Some((prev_block, prev_joined)) = prev_line
            && !prev_joined
        {
            if prev_block != line.block {
                text.push('\n');
            } else if !text.ends_with(' ') && !line_chars[0].c.is_whitespace() {
                text.push(' ');
            }
        }

        let has_next_nonempty = layout.lines[line_idx + 1..].iter().any(|next| {
            layout
                .chars
                .get(next.chars.clone())
                .is_some_and(|next_chars| !next_chars.is_empty())
        });
        let drop_trailing_hyphen = line.joined
            && has_next_nonempty
            && line_chars
                .last()
                .is_some_and(|ch| matches!(ch.c, '-' | '\u{00AD}' | '\u{2010}'));
        let emit_len = if drop_trailing_hyphen {
            line_chars.len() - 1
        } else {
            line_chars.len()
        };

        for (char_in_line, ch) in line_chars[..emit_len].iter().enumerate() {
            let byte_start = text.len();
            text.push(ch.c);
            let byte_end = text.len();
            chars.push(MappedChar {
                byte_start,
                byte_end,
                line_idx,
                char_in_line,
                rect: ch.quad.bounds(),
            });
        }

        if drop_trailing_hyphen {
            let hyphen_idx = line_chars.len() - 1;
            dropped_hyphens.push(DroppedHyphen {
                byte_boundary: text.len(),
                line_idx,
                char_in_line: hyphen_idx,
                rect: line_chars[hyphen_idx].quad.bounds(),
            });
        }

        prev_line = Some((line.block, drop_trailing_hyphen));
    }

    PageTextMap {
        text,
        chars,
        dropped_hyphens,
    }
}

/// Searches a page's joined [`TextLayout`] with `finder` and produces Phase-1 [`RedactionMark`]s.
///
/// Consecutive lines inside a block are joined with spaces (while soft-hyphenated wraps drop the
/// trailing hyphen from the searchable stream yet still redact the hyphen glyph when a match
/// crosses the break), and distinct blocks are separated with newlines. Covered characters for each
/// matched span are grouped per line into one tight [`PageRect`] per spanned line, storing the full
/// matched text in [`RedactionMark::expected_removed_text`].
#[must_use]
pub fn mark_spans_from_text_layout(
    page: usize,
    layout: &TextLayout,
    finder: impl Fn(&str) -> Vec<(usize, usize)>,
) -> Vec<RedactionMark> {
    let map = build_page_text_map(layout);
    let mut marks = Vec::new();

    for (byte_start, byte_end) in finder(&map.text) {
        let Some(matched_slice) = map.text.get(byte_start..byte_end) else {
            continue;
        };
        if matched_slice.is_empty() {
            continue;
        }

        let mut per_line: BTreeMap<usize, (usize, PageRect)> = BTreeMap::new();

        let first_char = map.chars.partition_point(|ch| ch.byte_end <= byte_start);
        for ch in &map.chars[first_char..] {
            if ch.byte_start >= byte_end {
                break;
            }
            per_line
                .entry(ch.line_idx)
                .and_modify(|(first, rect)| {
                    *first = (*first).min(ch.char_in_line);
                    *rect = union_rect(*rect, ch.rect);
                })
                .or_insert((ch.char_in_line, ch.rect));
        }

        let first_dh = map
            .dropped_hyphens
            .partition_point(|dh| dh.byte_boundary <= byte_start);
        for dh in &map.dropped_hyphens[first_dh..] {
            if dh.byte_boundary >= byte_end {
                break;
            }
            per_line
                .entry(dh.line_idx)
                .and_modify(|(first, rect)| {
                    *first = (*first).min(dh.char_in_line);
                    *rect = union_rect(*rect, dh.rect);
                })
                .or_insert((dh.char_in_line, dh.rect));
        }

        for (line_idx, (char_start, rect)) in per_line {
            marks.push(RedactionMark {
                id: format!("redact-p{page}-l{line_idx}-c{char_start}"),
                page,
                rect,
                expected_removed_text: Some(matched_slice.to_owned()),
                fill_color: [0.0, 0.0, 0.0],
            });
        }
    }

    marks
}

/// Searches a page's [`TextLayout`] for `pattern` and produces Phase-1 [`RedactionMark`]s (plan O.7).
#[must_use]
pub fn mark_from_text_layout(
    page: usize,
    layout: &TextLayout,
    pattern: &RedactionPattern,
) -> Vec<RedactionMark> {
    mark_spans_from_text_layout(page, layout, |text| find_pattern_byte_spans(text, pattern))
}

fn find_pattern_byte_spans(text: &str, pattern: &RedactionPattern) -> Vec<(usize, usize)> {
    match pattern {
        RedactionPattern::Literal { text: needle, case } => {
            if needle.is_empty() {
                return Vec::new();
            }
            let mut spans = Vec::new();
            match case {
                PatternCase::Sensitive => {
                    let mut start = 0;
                    while let Some(pos) = text[start..].find(needle.as_str()) {
                        let abs = start + pos;
                        spans.push((abs, abs + needle.len()));
                        start = abs + needle.len();
                    }
                }
                PatternCase::Insensitive => {
                    let hay = text.to_ascii_lowercase();
                    let ndl = needle.to_ascii_lowercase();
                    let mut start = 0;
                    while let Some(pos) = hay[start..].find(&ndl) {
                        let abs = start + pos;
                        spans.push((abs, abs + ndl.len()));
                        start = abs + ndl.len();
                    }
                }
            }
            spans
        }
        RedactionPattern::Ssn => find_ssn_spans(text),
        RedactionPattern::Email => find_email_spans(text),
        RedactionPattern::CreditCard => find_credit_card_spans(text),
        RedactionPattern::Phone => find_phone_spans(text),
    }
}

fn find_email_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    for part in text.split_whitespace() {
        if let Some(rel) = text.get(i..).and_then(|tail| tail.find(part)) {
            let start = i + rel;
            let trimmed = part
                .trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '<' | '>'));
            if let Some((local, domain)) = trimmed.split_once('@')
                && !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
            {
                let offset = part.find(trimmed).unwrap_or(0);
                out.push((start + offset, start + offset + trimmed.len()));
            }
            i = start + part.len();
        }
    }
    out
}

fn left_not_alnum_or(bytes: &[u8], start: usize, forbidden: &[u8]) -> bool {
    start == 0
        || bytes
            .get(start - 1)
            .is_none_or(|&b| !b.is_ascii_alphanumeric() && !forbidden.contains(&b))
}

fn right_not_alnum_or(bytes: &[u8], end: usize, forbidden: &[u8]) -> bool {
    bytes
        .get(end)
        .is_none_or(|&b| !b.is_ascii_alphanumeric() && !forbidden.contains(&b))
}

fn right_not_decimal_digit(bytes: &[u8], end: usize) -> bool {
    !(bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
}

fn scan_digit_run(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    end
}

fn is_four_digit_year(bytes: &[u8]) -> bool {
    bytes.len() == 4
        && bytes.iter().all(u8::is_ascii_digit)
        && ((bytes[0] == b'1' && bytes[1] == b'9') || (bytes[0] == b'2' && bytes[1] == b'0'))
}

fn find_ssn_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }

        // 1. Dashed SSN (`DDD-DD-DDDD`) bounded by non-ASCII-alphanumeric and non-`-`.
        if i + 11 <= len
            && bytes[i + 3] == b'-'
            && bytes[i + 6] == b'-'
            && bytes[i..i + 3].iter().all(u8::is_ascii_digit)
            && bytes[i + 4..i + 6].iter().all(u8::is_ascii_digit)
            && bytes[i + 7..i + 11].iter().all(u8::is_ascii_digit)
            && left_not_alnum_or(bytes, i, b"-")
            && right_not_alnum_or(bytes, i + 11, b"-")
        {
            out.push((i, i + 11));
            i += 11;
            continue;
        }

        // 2. Undashed 9-digit SSN (`DDDDDDDDD`) bounded by non-ASCII-alphanumeric, non-`-`, non-`.`.
        if i + 9 <= len
            && bytes[i..i + 9].iter().all(u8::is_ascii_digit)
            && left_not_alnum_or(bytes, i, b"-.")
            && right_not_alnum_or(bytes, i + 9, b"-.")
        {
            out.push((i, i + 9));
            i += 9;
            continue;
        }

        i += 1;
    }

    out
}

fn find_credit_card_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }

        let d0_end = scan_digit_run(bytes, i);
        let len0 = d0_end - i;

        if !left_not_alnum_or(bytes, i, b"-.") {
            i = d0_end;
            continue;
        }

        // 1. Contiguous 13..=19 digit payment card number.
        if (13..=19).contains(&len0)
            && right_not_alnum_or(bytes, d0_end, b"-")
            && right_not_decimal_digit(bytes, d0_end)
        {
            out.push((i, d0_end));
            i = d0_end;
            continue;
        }

        // 2. Grouped card starting with a 4-digit BIN group and a consistent `-` or ` ` separator.
        if len0 == 4 && d0_end < len && matches!(bytes[d0_end], b'-' | b' ') {
            let sep = bytes[d0_end];
            let mut groups: Vec<(usize, usize)> = vec![(i, d0_end)];
            let mut cursor = d0_end;
            while cursor + 1 < len && bytes[cursor] == sep && bytes[cursor + 1].is_ascii_digit() {
                let g_start = cursor + 1;
                let g_end = scan_digit_run(bytes, g_start);
                groups.push((g_start, g_end));
                cursor = g_end;
                if sep == b' ' && groups.len() >= 6 {
                    break;
                }
            }

            if sep == b'-' {
                let total_digits: usize = groups.iter().map(|&(s, e)| e - s).sum();
                let valid_groups = (3..=5).contains(&groups.len())
                    && groups.iter().all(|&(s, e)| (1..=6).contains(&(e - s)));
                if valid_groups
                    && (13..=19).contains(&total_digits)
                    && right_not_alnum_or(bytes, cursor, b"-")
                    && right_not_decimal_digit(bytes, cursor)
                {
                    out.push((i, cursor));
                }
                i = cursor;
                continue;
            }

            let g_len = |idx: usize| groups[idx].1 - groups[idx].0;
            if groups.len() >= 5
                && (0..5).all(|idx| g_len(idx) == 4)
                && is_four_digit_year(&bytes[groups[0].0..groups[0].1])
            {
                // Skip leading calendar year so the following 4x4 card groups match cleanly.
                i = d0_end;
                continue;
            }

            let matched_end = if groups.len() >= 3 && g_len(1) == 6 && matches!(g_len(2), 4 | 5) {
                Some(groups[2].1)
            } else if groups.len() >= 4
                && g_len(1) == 4
                && g_len(2) == 4
                && (1..=4).contains(&g_len(3))
            {
                if g_len(3) == 4 && groups.len() >= 5 && g_len(4) == 3 {
                    Some(groups[4].1)
                } else {
                    Some(groups[3].1)
                }
            } else {
                None
            };

            if let Some(end) = matched_end
                && right_not_alnum_or(bytes, end, b"-")
                && right_not_decimal_digit(bytes, end)
            {
                out.push((i, end));
                i = end;
                continue;
            }
        }

        i = d0_end;
    }

    out
}

fn valid_phone_right(bytes: &[u8], end: usize) -> bool {
    right_not_alnum_or(bytes, end, b"-") && right_not_decimal_digit(bytes, end)
}

fn match_paren_phone(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    let mut total_digits = 0usize;

    if bytes.get(pos) == Some(&b'+') {
        pos += 1;
        let cc_end = scan_digit_run(bytes, pos);
        let cc_len = cc_end - pos;
        if !(1..=3).contains(&cc_len) {
            return None;
        }
        total_digits += cc_len;
        pos = cc_end;
        if bytes
            .get(pos)
            .is_some_and(|&b| matches!(b, b' ' | b'-' | b'.'))
        {
            pos += 1;
        }
    } else if bytes.get(pos) == Some(&b'1')
        && bytes
            .get(pos + 1)
            .is_some_and(|&b| matches!(b, b' ' | b'-' | b'('))
    {
        total_digits += 1;
        pos += 1;
        if bytes.get(pos).is_some_and(|&b| matches!(b, b' ' | b'-')) {
            pos += 1;
        }
    }

    if bytes.get(pos) != Some(&b'(') {
        return None;
    }
    pos += 1;
    let area_end = scan_digit_run(bytes, pos);
    let area_len = area_end - pos;
    if !(2..=4).contains(&area_len) || bytes.get(area_end) != Some(&b')') {
        return None;
    }
    total_digits += area_len;
    pos = area_end + 1;

    if bytes
        .get(pos)
        .is_some_and(|&b| matches!(b, b' ' | b'-' | b'.'))
    {
        pos += 1;
    }

    let exch_end = scan_digit_run(bytes, pos);
    let exch_len = exch_end - pos;
    if !(3..=4).contains(&exch_len) {
        return None;
    }
    total_digits += exch_len;
    pos = exch_end;

    if !bytes
        .get(pos)
        .is_some_and(|&b| matches!(b, b'-' | b' ' | b'.'))
    {
        return None;
    }
    pos += 1;

    let sub_end = scan_digit_run(bytes, pos);
    let sub_len = sub_end - pos;
    if sub_len != 4 {
        return None;
    }
    total_digits += sub_len;

    if (7..=15).contains(&total_digits) && valid_phone_right(bytes, sub_end) {
        Some(sub_end)
    } else {
        None
    }
}

fn match_intl_phone(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'+') {
        return None;
    }
    let cc_start = start + 1;
    let cc_end = scan_digit_run(bytes, cc_start);
    let cc_len = cc_end - cc_start;
    if !(1..=3).contains(&cc_len) {
        return None;
    }
    let sep1 = *bytes.get(cc_end)?;
    if !matches!(sep1, b'-' | b' ' | b'.') {
        return None;
    }

    let is_nanp = cc_len == 1 && bytes[cc_start] == b'1';
    let mut pos = cc_end;
    let mut total_digits = cc_len;
    let mut group_count = 0usize;
    let mut last_valid_end: Option<usize> = None;

    while pos + 1 < bytes.len() {
        let sep = bytes[pos];
        if !matches!(sep, b'-' | b' ' | b'.') {
            break;
        }
        let g_start = pos + 1;
        if !bytes[g_start].is_ascii_digit() {
            break;
        }
        let g_end = scan_digit_run(bytes, g_start);
        let g_len = g_end - g_start;
        if sep == b' '
            && total_digits >= 10
            && group_count >= 2
            && (total_digits + g_len > 15 || is_four_digit_year(&bytes[g_start..g_end]))
        {
            break;
        }
        if total_digits + g_len > 15 {
            if sep != b' ' {
                return None;
            }
            break;
        }
        total_digits += g_len;
        group_count += 1;
        pos = g_end;

        let valid_len = if is_nanp {
            total_digits == 11
        } else {
            (8..=15).contains(&total_digits)
        };
        if valid_len && group_count >= 2 && valid_phone_right(bytes, pos) {
            last_valid_end = Some(pos);
        }
        if is_nanp && total_digits >= 11 {
            break;
        }
    }

    let valid_total = if is_nanp {
        total_digits == 11
    } else {
        (8..=15).contains(&total_digits)
    };
    if group_count >= 2 && valid_total {
        last_valid_end
    } else {
        None
    }
}

fn match_delimited_phone(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    let first_end = scan_digit_run(bytes, pos);
    let first_len = first_end - pos;

    let required_sep = if first_len == 1 && bytes[pos] == b'1' {
        let sep = *bytes.get(first_end)?;
        if !matches!(sep, b'-' | b'.') {
            return None;
        }
        pos = first_end + 1;
        Some(sep)
    } else {
        None
    };

    let g1_end = scan_digit_run(bytes, pos);
    if g1_end - pos != 3 {
        return None;
    }
    let sep = *bytes.get(g1_end)?;
    if !matches!(sep, b'-' | b'.') {
        return None;
    }
    if let Some(req) = required_sep
        && sep != req
    {
        return None;
    }

    let g2_start = g1_end + 1;
    let g2_end = scan_digit_run(bytes, g2_start);
    let g2_len = g2_end - g2_start;

    if g2_len == 3 && bytes.get(g2_end) == Some(&sep) {
        let g3_start = g2_end + 1;
        let g3_end = scan_digit_run(bytes, g3_start);
        if g3_end - g3_start == 4 && valid_phone_right(bytes, g3_end) {
            return Some(g3_end);
        }
        return None;
    }

    if required_sep.is_none() && sep == b'-' && g2_len == 4 && valid_phone_right(bytes, g2_end) {
        return Some(g2_end);
    }

    None
}

fn try_match_phone_at(bytes: &[u8], start: usize) -> Option<usize> {
    let valid_left = match bytes[start] {
        b'+' | b'(' => left_not_alnum_or(bytes, start, b"+-"),
        _ => left_not_alnum_or(bytes, start, b"+-."),
    };
    if !valid_left {
        return None;
    }

    match_paren_phone(bytes, start)
        .or_else(|| match_intl_phone(bytes, start))
        .or_else(|| match_delimited_phone(bytes, start))
}

fn find_phone_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let starts_phone = bytes[i].is_ascii_digit() || matches!(bytes[i], b'+' | b'(');
        if starts_phone && let Some(end) = try_match_phone_at(bytes, i) {
            out.push((i, end));
            i = end;
            continue;
        }
        i += 1;
    }

    out
}

fn map_mu_error(err: ecclesia_mupdf::MuError) -> PdfDocError {
    if err.message().contains("out of range") {
        PdfDocError::OutOfRange(err.to_string())
    } else {
        PdfDocError::InvalidPdf(err.to_string())
    }
}

/// Permanently applies `marks` to `pdf_bytes` through MuPDF's `pdf_redact_page` and performs a
/// full non-incremental garbage-collected rewrite so no redacted text, vectors, images, or
/// metadata remain in the file (plan O.7, D3, D4).
///
/// # Errors
///
/// Returns [`PdfDocError`] if any mark targets an out-of-range page or the PDF cannot be parsed.
pub fn apply_redactions(
    pdf_bytes: &[u8],
    marks: &[RedactionMark],
    options: &RedactionOptions,
) -> Result<Vec<u8>> {
    let specs: Vec<RedactionSpec> = marks
        .iter()
        .map(|m| RedactionSpec {
            page: m.page,
            rect: m.rect,
            fill_color: m.fill_color,
        })
        .collect();
    let flags = RedactionFlags {
        black_boxes: options.box_style == RedactionBoxStyle::SolidFill,
        redact_text: options.redact_text == ScrubMode::Scrub,
        redact_vectors: options.redact_vectors == ScrubMode::Scrub,
        redact_images: options.redact_images == ScrubMode::Scrub,
        scrub_metadata: options.scrub_metadata == ScrubMode::Scrub,
        scrub_attachments: options.scrub_attachments == ScrubMode::Scrub,
        scrub_hidden_layers: options.scrub_hidden_layers == ScrubMode::Scrub,
        scrub_overlapping_annots: options.scrub_overlapping_annots == ScrubMode::Scrub,
        scrub_overlapping_forms: options.scrub_overlapping_forms == ScrubMode::Scrub,
    };
    redact_pdf_bytes(pdf_bytes, &specs, flags).map_err(map_mu_error)
}

fn merge_hit_lists(raw_matches: Vec<String>, joined_matches: Vec<String>) -> Vec<String> {
    let (mut merged, extra) = if joined_matches.len() > raw_matches.len() {
        (joined_matches, raw_matches)
    } else {
        (raw_matches, joined_matches)
    };
    for hit in extra {
        if !merged
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&hit))
        {
            merged.push(hit);
        }
    }
    merged
}

fn collect_span_strings(text: &str, pat: &RedactionPattern) -> Vec<String> {
    find_pattern_byte_spans(text, pat)
        .into_iter()
        .filter_map(|(s, e)| text.get(s..e).map(str::to_owned))
        .collect()
}

/// Reopens `redacted_pdf` in MuPDF and searches every page's raw and joined extracted text plus
/// PDF `/Info` and XMP `/Metadata` for `forbidden_patterns` (plan O.7).
///
/// Verification is fail-closed: empty or whitespace-only literal patterns are ignored when
/// counting [`RedactionVerification::targets_checked`], and [`RedactionVerification::is_clean`]
/// returns `false` whenever `targets_checked == 0`. Literal targets are always checked
/// case-insensitively across both raw and joined page text to catch cross-line wraps and case
/// variants.
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidPdf`] if the PDF cannot be opened in MuPDF.
pub fn verify_redaction(
    redacted_pdf: &[u8],
    forbidden_patterns: &[RedactionPattern],
) -> Result<RedactionVerification> {
    let verify_patterns: Vec<RedactionPattern> = forbidden_patterns
        .iter()
        .filter_map(|pat| match pat {
            RedactionPattern::Literal { text, .. } => {
                if text.trim().is_empty() {
                    None
                } else {
                    Some(RedactionPattern::Literal {
                        text: text.clone(),
                        case: PatternCase::Insensitive,
                    })
                }
            }
            RedactionPattern::Ssn => Some(RedactionPattern::Ssn),
            RedactionPattern::Email => Some(RedactionPattern::Email),
            RedactionPattern::CreditCard => Some(RedactionPattern::CreditCard),
            RedactionPattern::Phone => Some(RedactionPattern::Phone),
        })
        .collect();
    let targets_checked = verify_patterns.len();

    let doc = Document::from_bytes(redacted_pdf, "application/pdf")
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let count = doc
        .page_count()
        .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;

    if targets_checked == 0 {
        return Ok(RedactionVerification {
            pages_checked: count,
            targets_checked: 0,
            remaining_hits: Vec::new(),
        });
    }

    let mut hits = Vec::new();

    for (k, s) in pdf_info_entries(redacted_pdf).map_err(map_mu_error)? {
        let normalized = if s.contains(['\n', '\r']) {
            Some(s.split_whitespace().collect::<Vec<_>>().join(" "))
        } else {
            None
        };
        for pat in &verify_patterns {
            let raw_hit = !find_pattern_byte_spans(&s, pat).is_empty();
            let norm_hit = normalized
                .as_deref()
                .is_some_and(|n| !find_pattern_byte_spans(n, pat).is_empty());
            if raw_hit || norm_hit {
                hits.push(VerificationHit {
                    location: format!("metadata:Info/{k}"),
                    matched: describe_pattern(pat),
                });
            }
        }
    }

    for page_idx in 0..count {
        let page = doc
            .load_page(page_idx)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let stext = page
            .text(None)
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let raw_text = stext
            .text()
            .map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
        let joined_text = build_page_text_map(&stext.layout()).text;

        for pat in &verify_patterns {
            let raw_matches = collect_span_strings(&raw_text, pat);
            let joined_matches = collect_span_strings(&joined_text, pat);
            for matched in merge_hit_lists(raw_matches, joined_matches) {
                hits.push(VerificationHit {
                    location: format!("page:{page_idx}"),
                    matched,
                });
            }
        }
    }

    Ok(RedactionVerification {
        pages_checked: count,
        targets_checked,
        remaining_hits: hits,
    })
}

fn describe_pattern(pat: &RedactionPattern) -> String {
    match pat {
        RedactionPattern::Literal { text, .. } => text.clone(),
        RedactionPattern::Ssn => "SSN".into(),
        RedactionPattern::Email => "Email".into(),
        RedactionPattern::CreditCard => "CreditCard".into(),
        RedactionPattern::Phone => "Phone".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use ecclesia_mupdf::Document;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;
    use crate::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    /// Encodes `input` into a valid PDF `/LZWDecode` byte stream (MSB-first, 9-bit codes with
    /// periodic ClearCode 256 so the decoder never needs to widen past 9 bits, ending in EOD 257).
    fn lzw_encode_pdf(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut bit_buf: u32 = 0;
        let mut bit_count: u32 = 0;
        let mut push_9 = |code: u16| {
            bit_buf = (bit_buf << 9) | u32::from(code);
            bit_count += 9;
            while bit_count >= 8 {
                bit_count -= 8;
                out.push(((bit_buf >> bit_count) & 0xFF) as u8);
            }
        };

        push_9(256); // LZW_CLEAR
        for (idx, &byte) in input.iter().enumerate() {
            if idx > 0 && idx % 200 == 0 {
                push_9(256); // Reset table before 9-bit EarlyChange threshold (511)
            }
            push_9(u16::from(byte));
        }
        push_9(257); // LZW_EOD
        if bit_count > 0 {
            out.push(((bit_buf << (8 - bit_count)) & 0xFF) as u8);
        }
        out
    }

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).expect("zlib write");
        enc.finish().expect("zlib finish")
    }

    fn push_xref_entry(buf: &mut Vec<u8>, kind: u8, field2: u32, field3: u16) {
        buf.push(kind);
        buf.extend_from_slice(&field2.to_be_bytes());
        buf.extend_from_slice(&field3.to_be_bytes());
    }

    /// Builds a valid PDF 1.5 containing:
    /// (a) an `/LZWDecode` content stream,
    /// (b) an `/ObjStm` compressed object stream holding Page, Font, and `/Info` (with secret), and
    /// (c) an incremental update revision after `%%EOF` updating the LZW content stream.
    fn build_lzw_objstm_incremental_pdf(secret: &str) -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");

        // Obj 1: Catalog
        let off1 = pdf.len() as u32;
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        // Obj 2: Pages
        let off2 = pdf.len() as u32;
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

        // Obj 5: LZW-compressed content stream (base revision)
        let content_v1 = format!(
            "BT /F1 12 Tf\n1 0 0 1 72 720 Tm ({secret}) Tj\n1 0 0 1 72 680 Tm (Public Statement) Tj\nET\n"
        );
        let lzw_v1 = lzw_encode_pdf(content_v1.as_bytes());
        let off5 = pdf.len() as u32;
        let hdr5 = format!(
            "5 0 obj\n<< /Filter /LZWDecode /Length {} >>\nstream\n",
            lzw_v1.len()
        );
        pdf.extend_from_slice(hdr5.as_bytes());
        pdf.extend_from_slice(&lzw_v1);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        // Obj 6: Compressed /ObjStm storing Obj 3 (Page), Obj 4 (Font), and Obj 7 (Info with secret)
        let obj3_body = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\n";
        let obj4_body = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\n";
        let obj7_body = format!("<< /Subject ({secret}) /Author (Audit) >>\n");
        let off_in_stm_4 = obj3_body.len();
        let off_in_stm_7 = off_in_stm_4 + obj4_body.len();
        let stm_index = format!("3 0 4 {off_in_stm_4} 7 {off_in_stm_7}\n");
        let mut stm_plain = Vec::new();
        stm_plain.extend_from_slice(stm_index.as_bytes());
        stm_plain.extend_from_slice(obj3_body);
        stm_plain.extend_from_slice(obj4_body);
        stm_plain.extend_from_slice(obj7_body.as_bytes());
        let stm_compressed = zlib_compress(&stm_plain);

        let off6 = pdf.len() as u32;
        let hdr6 = format!(
            "6 0 obj\n<< /Type /ObjStm /N 3 /First {} /Filter /FlateDecode /Length {} >>\nstream\n",
            stm_index.len(),
            stm_compressed.len()
        );
        pdf.extend_from_slice(hdr6.as_bytes());
        pdf.extend_from_slice(&stm_compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        // Obj 8: Base /XRef stream
        let off8 = pdf.len() as u32;
        let mut xref1 = Vec::new();
        push_xref_entry(&mut xref1, 0, 0, 65535); // 0: free
        push_xref_entry(&mut xref1, 1, off1, 0); // 1: Catalog
        push_xref_entry(&mut xref1, 1, off2, 0); // 2: Pages
        push_xref_entry(&mut xref1, 2, 6, 0); // 3: Page in ObjStm 6 idx 0
        push_xref_entry(&mut xref1, 2, 6, 1); // 4: Font in ObjStm 6 idx 1
        push_xref_entry(&mut xref1, 1, off5, 0); // 5: LZW content stream
        push_xref_entry(&mut xref1, 1, off6, 0); // 6: ObjStm
        push_xref_entry(&mut xref1, 2, 6, 2); // 7: Info in ObjStm 6 idx 2
        push_xref_entry(&mut xref1, 1, off8, 0); // 8: XRef stream
        let hdr8 = format!(
            "8 0 obj\n<< /Type /XRef /Size 9 /W [1 4 2] /Root 1 0 R /Info 7 0 R /Length {} >>\nstream\n",
            xref1.len()
        );
        pdf.extend_from_slice(hdr8.as_bytes());
        pdf.extend_from_slice(&xref1);
        pdf.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{off8}\n%%EOF\n").as_bytes(),
        );

        // Incremental update revision: replace Obj 5 with a second LZW-compressed content stream.
        let content_v2 = format!(
            "BT /F1 12 Tf\n1 0 0 1 72 720 Tm ({secret}) Tj\n1 0 0 1 72 680 Tm (Public Statement) Tj\nET\n"
        );
        let lzw_v2 = lzw_encode_pdf(content_v2.as_bytes());
        let off5_v2 = pdf.len() as u32;
        let hdr5_v2 = format!(
            "5 0 obj\n<< /Filter /LZWDecode /Length {} >>\nstream\n",
            lzw_v2.len()
        );
        pdf.extend_from_slice(hdr5_v2.as_bytes());
        pdf.extend_from_slice(&lzw_v2);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");

        // Obj 9: Incremental /XRef stream pointing /Prev to base XRef
        let off9 = pdf.len() as u32;
        let mut xref2 = Vec::new();
        push_xref_entry(&mut xref2, 1, off5_v2, 0); // 5: updated LZW stream
        push_xref_entry(&mut xref2, 1, off9, 0); // 9: incremental XRef
        let hdr9 = format!(
            "9 0 obj\n<< /Type /XRef /Size 10 /Index [5 1 9 1] /W [1 4 2] /Prev {off8} /Root 1 0 R /Info 7 0 R /Length {} >>\nstream\n",
            xref2.len()
        );
        pdf.extend_from_slice(hdr9.as_bytes());
        pdf.extend_from_slice(&xref2);
        pdf.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{off9}\n%%EOF\n").as_bytes(),
        );

        pdf
    }

    #[test]
    fn two_phase_redaction_permanently_strips_secrets_and_verifies_clean() {
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "BT /F1 12 Tf\n1 0 0 1 72 720 Tm (SSN: 123-45-6789) Tj\n1 0 0 1 72 680 Tm (Contact: secret@example.com) Tj\n1 0 0 1 72 640 Tm (Public Statement) Tj\nET".into(),
            crop_box: None,
        });
        let pdf = b.build().expect("build");

        let mupdf_doc = Document::from_bytes(&pdf, "application/pdf").expect("open");
        let layout = mupdf_doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("t")
            .layout();

        let mut marks = mark_from_text_layout(0, &layout, &RedactionPattern::Ssn);
        marks.extend(mark_from_text_layout(0, &layout, &RedactionPattern::Email));
        assert_eq!(marks.len(), 2, "marked both SSN and Email");

        let redacted =
            apply_redactions(&pdf, &marks, &RedactionOptions::default()).expect("redact");
        // Raw bytes must not contain the secret literals anywhere!
        let raw_ascii = String::from_utf8_lossy(&redacted);
        assert!(!raw_ascii.contains("123-45-6789"), "raw SSN stripped");
        assert!(
            !raw_ascii.contains("secret@example.com"),
            "raw email stripped"
        );

        let verification = verify_redaction(
            &redacted,
            &[
                RedactionPattern::Ssn,
                RedactionPattern::Email,
                RedactionPattern::Literal {
                    text: "123-45-6789".into(),
                    case: PatternCase::Insensitive,
                },
            ],
        )
        .expect("verify");
        assert!(
            verification.is_clean(),
            "remaining: {:?}",
            verification.remaining_hits
        );

        // Non-redacted text remains intact.
        let rdoc = Document::from_bytes(&redacted, "application/pdf").expect("open redacted");
        let text = rdoc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("t")
            .text()
            .expect("s");
        assert!(text.contains("Public Statement"), "got: {text}");
    }

    #[test]
    fn redacts_secret_across_lzw_stream_objstm_and_incremental_update() {
        let secret = "TOPSECRET-LZW-OBJSTM-42";
        let pdf = build_lzw_objstm_incremental_pdf(secret);

        // Confirm MuPDF decodes the LZW stream, ObjStm, and incremental update before redaction.
        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open lzw+objstm pdf");
        let stext = doc.load_page(0).expect("page 0").text(None).expect("stext");
        let extracted = stext.text().expect("plain text");
        assert!(
            extracted.contains(secret),
            "secret must be extractable before redaction: {extracted}"
        );
        assert!(
            extracted.contains("Public Statement"),
            "public line must be extractable before redaction: {extracted}"
        );
        let pre_info = pdf_info_entries(&pdf).expect("info entries before");
        assert!(
            pre_info.iter().any(|(_, v)| v.contains(secret)),
            "secret must be present in ObjStm /Info before redaction: {pre_info:?}"
        );

        let layout = stext.layout();
        let pattern = RedactionPattern::Literal {
            text: secret.to_owned(),
            case: PatternCase::Sensitive,
        };
        let marks = mark_from_text_layout(0, &layout, &pattern);
        assert_eq!(marks.len(), 1, "expected exactly one mark for secret");

        let redacted =
            apply_redactions(&pdf, &marks, &RedactionOptions::default()).expect("apply redaction");

        // 1. Independent MuPDF verification must report zero hits across pages and metadata.
        let verification = verify_redaction(&redacted, &[pattern]).expect("verify");
        assert!(
            verification.is_clean(),
            "verification found remaining hits: {:?}",
            verification.remaining_hits
        );

        // 2. Raw output bytes must contain zero trace of the secret phrase (no LZW or incremental leftovers).
        assert!(
            !redacted
                .windows(secret.len())
                .any(|w| w == secret.as_bytes()),
            "raw output bytes must not contain the redacted secret"
        );
        let raw_ascii = String::from_utf8_lossy(&redacted);
        assert!(
            !raw_ascii.contains("TOPSECRET"),
            "no trace of redacted secret prefix in output"
        );

        // 3. Non-redacted text remains intact in the rewritten document.
        let reopened = Document::from_bytes(&redacted, "application/pdf").expect("reopen");
        let post_text = reopened
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("t")
            .text()
            .expect("s");
        assert!(
            post_text.contains("Public Statement"),
            "non-redacted text must survive: {post_text}"
        );
    }

    fn synthetic_layout(lines_spec: &[(usize, bool, &str, f32)]) -> TextLayout {
        use ecclesia_mupdf::{PagePoint, Quad, TextBlock, TextChar, TextLine};

        let mut blocks: Vec<TextBlock> = Vec::new();
        let mut lines: Vec<TextLine> = Vec::new();
        let mut chars: Vec<TextChar> = Vec::new();

        for &(block_idx, joined, content, y0) in lines_spec {
            let char_start = chars.len();
            let mut x = 72.0_f32;
            for c in content.chars() {
                let x1 = x + 10.0;
                let y1 = y0 + 12.0;
                chars.push(TextChar {
                    c,
                    quad: Quad {
                        ul: PagePoint { x, y: y0 },
                        ur: PagePoint { x: x1, y: y0 },
                        ll: PagePoint { x, y: y1 },
                        lr: PagePoint { x: x1, y: y1 },
                    },
                    size: 12.0,
                });
                x = x1;
            }
            let char_end = chars.len();
            let bbox = PageRect {
                x0: 72.0,
                y0,
                x1: x,
                y1: y0 + 12.0,
            };
            let line_idx = lines.len();
            lines.push(TextLine {
                bbox,
                dir: PagePoint { x: 1.0, y: 0.0 },
                vertical: false,
                joined,
                block: block_idx,
                chars: char_start..char_end,
            });
            while blocks.len() <= block_idx {
                blocks.push(TextBlock {
                    bbox,
                    lines: line_idx..line_idx,
                });
            }
            let blk = &mut blocks[block_idx];
            if blk.lines.is_empty() {
                blk.lines = line_idx..line_idx + 1;
                blk.bbox = bbox;
            } else {
                blk.lines.end = line_idx + 1;
                blk.bbox = union_rect(blk.bbox, bbox);
            }
        }

        TextLayout {
            blocks,
            lines,
            chars,
        }
    }

    fn matched_slices<'a>(text: &'a str, pattern: &RedactionPattern) -> Vec<&'a str> {
        find_pattern_byte_spans(text, pattern)
            .into_iter()
            .map(|(s, e)| &text[s..e])
            .collect()
    }

    #[test]
    fn ssn_matcher_handles_boundaries_adjacent_numbers_and_undashed_forms() {
        assert_eq!(
            matched_slices("987-65-4321", &RedactionPattern::Ssn),
            vec!["987-65-4321"]
        );
        assert_eq!(
            matched_slices("123-45-6789 2024", &RedactionPattern::Ssn),
            vec!["123-45-6789"]
        );
        assert_eq!(
            matched_slices("555443333", &RedactionPattern::Ssn),
            vec!["555443333"]
        );
        assert_eq!(
            matched_slices(
                "SSN: 123-45-6789, alt 555443333 2024",
                &RedactionPattern::Ssn
            ),
            vec!["123-45-6789", "555443333"]
        );

        // Negative cases: overlong runs, decimals, and glued alphanumeric tokens.
        assert!(matched_slices("123-45-67890", &RedactionPattern::Ssn).is_empty());
        assert!(matched_slices("0123-45-6789", &RedactionPattern::Ssn).is_empty());
        assert!(matched_slices("123-45-6789-0", &RedactionPattern::Ssn).is_empty());
        assert!(matched_slices("1234567890", &RedactionPattern::Ssn).is_empty());
        assert!(matched_slices("3.141592653", &RedactionPattern::Ssn).is_empty());
        assert!(matched_slices("ID555443333", &RedactionPattern::Ssn).is_empty());
    }

    #[test]
    fn credit_card_and_phone_matchers_do_not_swallow_adjacent_years() {
        assert_eq!(
            matched_slices(
                "Card 4532-1234-5678-9012 2026",
                &RedactionPattern::CreditCard
            ),
            vec!["4532-1234-5678-9012"]
        );
        assert_eq!(
            matched_slices(
                "Card 4532 1234 5678 9012 2026",
                &RedactionPattern::CreditCard
            ),
            vec!["4532 1234 5678 9012"]
        );
        assert_eq!(
            matched_slices("2026 4532 1234 5678 9012", &RedactionPattern::CreditCard),
            vec!["4532 1234 5678 9012"]
        );
        assert_eq!(
            matched_slices("AmEx 3782 822463 10005 2026", &RedactionPattern::CreditCard),
            vec!["3782 822463 10005"]
        );
        assert_eq!(
            matched_slices("Raw 4532123456789012 2026", &RedactionPattern::CreditCard),
            vec!["4532123456789012"]
        );
        assert!(
            matched_slices("4532-1234-5678-9012-2026", &RedactionPattern::CreditCard).is_empty()
        );
        assert!(matched_slices("12345678901234567890", &RedactionPattern::CreditCard).is_empty());
        assert!(matched_slices("3.141592653589793", &RedactionPattern::CreditCard).is_empty());

        assert_eq!(
            matched_slices("Call (555) 123-4567 2026", &RedactionPattern::Phone),
            vec!["(555) 123-4567"]
        );
        assert_eq!(
            matched_slices("Call +1 (555) 123-4567 2026", &RedactionPattern::Phone),
            vec!["+1 (555) 123-4567"]
        );
        assert_eq!(
            matched_slices("2026 (555) 123-4567", &RedactionPattern::Phone),
            vec!["(555) 123-4567"]
        );
        assert_eq!(
            matched_slices("Tel: 555-123-4567 2026", &RedactionPattern::Phone),
            vec!["555-123-4567"]
        );
        assert_eq!(
            matched_slices("Intl: +1 555 123 4567 2026", &RedactionPattern::Phone),
            vec!["+1 555 123 4567"]
        );
        assert_eq!(
            matched_slices("Local: 555-4567 2026", &RedactionPattern::Phone),
            vec!["555-4567"]
        );
        assert!(matched_slices("Date 2026-12-10", &RedactionPattern::Phone).is_empty());
        assert!(matched_slices("Years 2024-2026", &RedactionPattern::Phone).is_empty());
        assert!(matched_slices("SSN 123-45-6789", &RedactionPattern::Phone).is_empty());
        assert!(matched_slices("555-123-45678", &RedactionPattern::Phone).is_empty());
    }

    #[test]
    fn multiline_wrapped_phrase_and_hyphenated_wrap_produce_tight_per_line_marks() {
        let layout =
            synthetic_layout(&[(0, false, "Project", 100.0), (0, false, "Nightfall", 116.0)]);
        let pat = RedactionPattern::Literal {
            text: "Project Nightfall".into(),
            case: PatternCase::Insensitive,
        };
        let marks = mark_from_text_layout(0, &layout, &pat);
        assert_eq!(
            marks.len(),
            2,
            "wrapped phrase must produce 2 per-line rects"
        );
        assert_eq!(
            marks[0].expected_removed_text.as_deref(),
            Some("Project Nightfall")
        );
        assert_eq!(
            marks[1].expected_removed_text.as_deref(),
            Some("Project Nightfall")
        );
        assert_eq!(
            marks[0].rect,
            PageRect {
                x0: 72.0,
                y0: 100.0,
                x1: 142.0,
                y1: 112.0,
            }
        );
        assert_eq!(
            marks[1].rect,
            PageRect {
                x0: 72.0,
                y0: 116.0,
                x1: 162.0,
                y1: 128.0,
            }
        );

        // Hyphenated wrap drops trailing `-` or U+00AD from searchable text while redacting it.
        for hyphen in ['-', '\u{00AD}'] {
            let line0 = format!("See con{hyphen}");
            let h_layout = synthetic_layout(&[
                (0, true, &line0, 200.0),
                (0, false, "fidential info", 216.0),
            ]);
            let h_pat = RedactionPattern::Literal {
                text: "confidential".into(),
                case: PatternCase::Insensitive,
            };
            let h_marks = mark_from_text_layout(0, &h_layout, &h_pat);
            assert_eq!(h_marks.len(), 2, "hyphenated word spans two lines");
            assert_eq!(
                h_marks[0].expected_removed_text.as_deref(),
                Some("confidential")
            );
            assert_eq!(
                h_marks[1].expected_removed_text.as_deref(),
                Some("confidential")
            );
            // Line 0 chars: "See con-" -> 'c' starts at x=112, '-' ends at x=152.
            assert_eq!(
                h_marks[0].rect,
                PageRect {
                    x0: 112.0,
                    y0: 200.0,
                    x1: 152.0,
                    y1: 212.0,
                },
                "trailing soft-break hyphen glyph must be covered by line 0 rect"
            );
            // Line 1 chars: "fidential" (9 chars) -> x=72..162.
            assert_eq!(
                h_marks[1].rect,
                PageRect {
                    x0: 72.0,
                    y0: 216.0,
                    x1: 162.0,
                    y1: 228.0,
                }
            );
        }

        // End-to-end PDF check: wrapped phrase is caught by verification before redaction and
        // completely removed after applying the 2 line marks.
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "BT /F1 12 Tf\n1 0 0 1 72 720 Tm (See Project) Tj\n1 0 0 1 72 706 Tm (Nightfall memo) Tj\n1 0 0 1 72 640 Tm (Public line) Tj\nET".into(),
            crop_box: None,
        });
        let pdf = b.build().expect("build wrapped pdf");

        let case_sensitive_pat = RedactionPattern::Literal {
            text: "project nightfall".into(),
            case: PatternCase::Sensitive,
        };
        let pre_verify =
            verify_redaction(&pdf, std::slice::from_ref(&case_sensitive_pat)).expect("pre verify");
        assert!(
            !pre_verify.is_clean(),
            "case-insensitive joined-page verification must detect wrapped phrase before redaction"
        );
        assert_eq!(pre_verify.targets_checked, 1);

        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open wrapped pdf");
        let pdf_layout = doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("stext")
            .layout();
        let pdf_marks = mark_from_text_layout(0, &pdf_layout, &pat);
        assert_eq!(
            pdf_marks.len(),
            2,
            "expected 2 line marks for wrapped phrase"
        );

        let redacted =
            apply_redactions(&pdf, &pdf_marks, &RedactionOptions::default()).expect("redact");
        let post_verify = verify_redaction(&redacted, &[pat]).expect("post verify");
        assert!(
            post_verify.is_clean(),
            "remaining: {:?}",
            post_verify.remaining_hits
        );
        assert_eq!(post_verify.targets_checked, 1);
    }

    #[test]
    fn verify_redaction_fails_closed_on_empty_or_whitespace_targets() {
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "BT /F1 12 Tf 72 720 Td (Public Text) Tj ET".into(),
            crop_box: None,
        });
        let pdf = b.build().expect("build pdf");

        let empty = verify_redaction(&pdf, &[]).expect("verify empty");
        assert_eq!(empty.targets_checked, 0);
        assert!(
            !empty.is_clean(),
            "empty target list must never report clean"
        );

        let whitespace = verify_redaction(
            &pdf,
            &[RedactionPattern::Literal {
                text: "   \t\n ".into(),
                case: PatternCase::Insensitive,
            }],
        )
        .expect("verify whitespace");
        assert_eq!(whitespace.targets_checked, 0);
        assert!(
            !whitespace.is_clean(),
            "whitespace-only target must never report clean"
        );
    }
}
