//! One page's text: hit testing, snapping, highlight and copy.
//!
//! Positions are character indexes into the page's [`TextLayout::chars`]. A *caret* is a boundary between characters
//! (`0..=len`); a range of carets is a stretch of text.

use core::ops::Range;

use ecclesia_mupdf::{PagePoint, PageRect, Quad, TextChar, TextLayout, TextLine};

use crate::selection::Granularity;
use crate::words::{self, Class};

/// How far outside a line, in multiples of its height, the pointer still counts as over its text.
const OVER_TEXT_SLACK: f32 = 0.25;

/// A page's text, ready for selection on the UI thread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageText {
    layout: TextLayout,
}

impl From<TextLayout> for PageText {
    fn from(layout: TextLayout) -> Self {
        Self::new(layout)
    }
}

impl PageText {
    /// Wraps a page's text as the workers read it.
    pub fn new(layout: TextLayout) -> Self {
        Self { layout }
    }

    /// The number of characters on the page.
    pub fn len(&self) -> usize {
        self.layout.chars.len()
    }

    /// Whether the page has no text (a scan, say).
    pub fn is_empty(&self) -> bool {
        self.layout.chars.is_empty()
    }

    /// The text as MuPDF laid it out: its blocks, lines and characters.
    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Whether `p` is over a line of text: where the pointer becomes an I-beam and a drag selects.
    pub fn is_over_text(&self, p: PagePoint) -> bool {
        self.layout.lines.iter().any(|line| {
            let slack = line_height(line) * OVER_TEXT_SLACK;
            distance(&line.bbox, p) <= slack
        })
    }

    /// The caret nearest to `p`: on the nearest line, between the characters either side of it.
    pub fn caret(&self, p: PagePoint) -> Option<usize> {
        let line = self.nearest_line(p)?;
        let t = along(line, p);
        let before = self
            .line_chars(line)
            .iter()
            .filter(|c| along(line, centre(&c.quad)) < t)
            .count();
        Some(line.chars.start + before)
    }

    /// The character nearest to `p`, on the nearest line.
    pub fn nearest_char(&self, p: PagePoint) -> Option<usize> {
        let line = self.nearest_line(p)?;
        let t = along(line, p);
        let chars = self.line_chars(line);
        let nearest = (0..chars.len()).min_by(|&a, &b| {
            let da = (along(line, centre(&chars[a].quad)) - t).abs();
            let db = (along(line, centre(&chars[b].quad)) - t).abs();
            da.total_cmp(&db)
        })?;
        Some(line.chars.start + nearest)
    }

    /// The stretch of text that character `i` belongs to at `granularity`: itself, its word (a run of letters, of
    /// spaces, or one other character), its line or its block.
    ///
    /// # Panics
    ///
    /// `i` is not a character of the page.
    pub fn unit(&self, i: usize, granularity: Granularity) -> Range<usize> {
        assert!(i < self.len(), "character {i} of {}", self.len());
        let line = self.line_of(i);
        match granularity {
            Granularity::Char => i..i + 1,
            Granularity::Word => self.word(i, line.chars.clone()),
            Granularity::Line => line.chars.clone(),
            Granularity::Paragraph => {
                let block = &self.layout.blocks[line.block];
                let first = &self.layout.lines[block.lines.start];
                let last = &self.layout.lines[block.lines.end - 1];
                first.chars.start..last.chars.end
            }
        }
    }

    /// The areas to paint for `range`: one quad per line it touches, from its first character's left edge to its
    /// last character's right edge, following the line's slant.
    ///
    /// Uses consistent per-line vertical bounds (so a taller bold word or script character does not slant or bloat
    /// the bar) and trims any vertical overlap between tightly leaded consecutive lines in the same column so
    /// multi-line highlights stay cleanly separated instead of clamping together.
    pub fn highlight(&self, range: Range<usize>) -> Vec<Quad> {
        let mut items: Vec<(PagePoint, Quad)> = self
            .line_spans_with_line(range)
            .map(|(line, chars)| (line.dir, line_span_quad(line.dir, chars)))
            .collect();
        separate_overlapping_lines(&mut items);
        items.into_iter().map(|(_, quad)| quad).collect()
    }

    /// The text of `range`: a line break between lines, a blank line between blocks. A word hyphenated across lines
    /// is joined again, as MuPDF's own text output does.
    pub fn text(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        // The block of the last line copied, and whether it ran on into the next.
        let mut previous: Option<(usize, bool)> = None;
        for line in &self.layout.lines {
            let start = line.chars.start.max(range.start);
            let mut end = line.chars.end.min(range.end);
            if start >= end {
                continue;
            }
            match previous {
                Some((_, true)) | None => {}
                Some((block, false)) => {
                    out.push_str(if block == line.block { "\n" } else { "\n\n" })
                }
            }
            let joined = line.joined && end == line.chars.end;
            if joined && is_hyphen(self.layout.chars[end - 1].c) {
                end -= 1;
            }
            out.extend(self.layout.chars[start..end].iter().map(|c| c.c));
            previous = Some((line.block, joined));
        }
        out
    }

    /// The characters whose middle lies in `rect` (a link's area, say), from the first to the last of them; `None`
    /// when none does.
    pub fn within(&self, rect: PageRect) -> Option<Range<usize>> {
        let inside = |c: &TextChar| {
            let p = centre(&c.quad);
            (rect.x0..=rect.x1).contains(&p.x) && (rect.y0..=rect.y1).contains(&p.y)
        };
        let first = self.layout.chars.iter().position(inside)?;
        let last = self.layout.chars.iter().rposition(inside)?;
        Some(first..last + 1)
    }

    fn line_chars(&self, line: &TextLine) -> &[TextChar] {
        &self.layout.chars[line.chars.clone()]
    }

    /// The characters of each line `range` touches, clipped to it, paired with the line metadata.
    fn line_spans_with_line(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (&TextLine, &[TextChar])> {
        self.layout.lines.iter().filter_map(move |line| {
            let start = line.chars.start.max(range.start);
            let end = line.chars.end.min(range.end);
            (start < end).then(|| (line, &self.layout.chars[start..end]))
        })
    }

    /// The line holding character `i`. Lines cover the characters in order, so this is a binary search.
    fn line_of(&self, i: usize) -> &TextLine {
        let at = self
            .layout
            .lines
            .partition_point(|line| line.chars.end <= i);
        &self.layout.lines[at]
    }

    /// The nearest line to `p`, by distance to its box: a line beside the pointer beats one above or below.
    fn nearest_line(&self, p: PagePoint) -> Option<&TextLine> {
        self.line_near(p).map(|i| &self.layout.lines[i])
    }

    /// The line nearest to `p`, as an index into [`TextLayout::lines`]; `None` on a page without text.
    pub fn line_near(&self, p: PagePoint) -> Option<usize> {
        self.layout
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.chars.is_empty())
            .min_by(|(_, a), (_, b)| distance(&a.bbox, p).total_cmp(&distance(&b.bbox, p)))
            .map(|(i, _)| i)
    }

    /// The word around character `i`, within its line.
    fn word(&self, i: usize, line: Range<usize>) -> Range<usize> {
        let class = words::class(self.layout.chars[i].c);
        if class == Class::Alone {
            return i..i + 1;
        }
        let same = |j: usize| words::class(self.layout.chars[j].c) == class;
        let start = (line.start..i)
            .rev()
            .take_while(|&j| same(j))
            .last()
            .unwrap_or(i);
        let end = (i + 1..line.end)
            .take_while(|&j| same(j))
            .last()
            .map_or(i + 1, |j| j + 1);
        start..end
    }
}

/// The hyphens MuPDF drops where it joins a word across lines (`fz_is_unicode_hyphen`).
fn is_hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{ad}' | '\u{2010}' | '\u{2011}')
}

fn centre(q: &Quad) -> PagePoint {
    PagePoint {
        x: (q.ul.x + q.ur.x + q.ll.x + q.lr.x) / 4.0,
        y: (q.ul.y + q.ur.y + q.ll.y + q.lr.y) / 4.0,
    }
}

/// How far along `line`'s baseline direction `p` is.
fn along(line: &TextLine, p: PagePoint) -> f32 {
    p.x * line.dir.x + p.y * line.dir.y
}

/// The line's height across its baseline (its width, for vertical text).
fn line_height(line: &TextLine) -> f32 {
    if line.dir.x.abs() >= line.dir.y.abs() {
        line.bbox.height()
    } else {
        line.bbox.width()
    }
}

/// The distance from `p` to the rectangle `r` (0 inside it).
fn distance(r: &PageRect, p: PagePoint) -> f32 {
    let dx = (r.x0 - p.x).max(p.x - r.x1).max(0.0);
    let dy = (r.y0 - p.y).max(p.y - r.y1).max(0.0);
    dx.hypot(dy)
}

/// Unit baseline direction `u` and perpendicular downward normal `n` for a text line.
fn line_axes(dir: PagePoint) -> (PagePoint, PagePoint) {
    let len = dir.x.hypot(dir.y);
    let u = if len > 1e-4 {
        PagePoint {
            x: dir.x / len,
            y: dir.y / len,
        }
    } else {
        PagePoint { x: 1.0, y: 0.0 }
    };
    let n = PagePoint { x: -u.y, y: u.x };
    (u, n)
}

fn dot(a: PagePoint, b: PagePoint) -> f32 {
    a.x * b.x + a.y * b.y
}

fn point_from_axes(u: PagePoint, n: PagePoint, along_u: f32, along_n: f32) -> PagePoint {
    PagePoint {
        x: u.x * along_u + n.x * along_n,
        y: u.y * along_u + n.y * along_n,
    }
}

fn median_f32(values: &mut [f32]) -> f32 {
    values.sort_by(f32::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) * 0.5
    }
}

/// Builds a level quad covering `chars` along `dir`, using the median top/bottom of visible glyphs
/// so an oversized bold opening word or superscript/subscript does not slant or bloat the bar.
fn line_span_quad(dir: PagePoint, chars: &[TextChar]) -> Quad {
    let (u, n) = line_axes(dir);
    let mut u_min = f32::INFINITY;
    let mut u_max = f32::NEG_INFINITY;
    let mut tops = Vec::with_capacity(chars.len());
    let mut bottoms = Vec::with_capacity(chars.len());
    let has_visible = chars.iter().any(|ch| !ch.c.is_whitespace());

    for ch in chars {
        let q = &ch.quad;
        for pt in [q.ul, q.ur, q.ll, q.lr] {
            let pu = dot(pt, u);
            u_min = u_min.min(pu);
            u_max = u_max.max(pu);
        }
        if !has_visible || !ch.c.is_whitespace() {
            let t = dot(q.ul, n).min(dot(q.ur, n));
            let b = dot(q.ll, n).max(dot(q.lr, n));
            if b >= t {
                tops.push(t);
                bottoms.push(b);
            }
        }
    }

    let (top, bottom) = if tops.is_empty() {
        let first = &chars[0].quad;
        (
            dot(first.ul, n).min(dot(first.ur, n)),
            dot(first.ll, n).max(dot(first.lr, n)),
        )
    } else {
        (median_f32(&mut tops), median_f32(&mut bottoms))
    };

    Quad {
        ul: point_from_axes(u, n, u_min, top),
        ur: point_from_axes(u, n, u_max, top),
        ll: point_from_axes(u, n, u_min, bottom),
        lr: point_from_axes(u, n, u_max, bottom),
    }
}

/// Minimum breathing gap between consecutive highlighted lines in the same column, as a fraction
/// of the average line height (clamped to `[0.75, 1.5]` page points).
const LINE_GAP_RATIO: f32 = 0.08;
const MIN_LINE_GAP_PT: f32 = 0.75;
const MAX_LINE_GAP_PT: f32 = 1.5;
/// Never shrink a line's quad thinner than this fraction of its original height when separating.
const MIN_RETAINED_HEIGHT_RATIO: f32 = 0.55;

/// Trims vertical overlap (or tight touching) between stacked line quads that share an orientation
/// and overlap horizontally, preventing multi-line highlights from clamping together with dark
/// double-painted overlap seams.
fn separate_overlapping_lines(items: &mut [(PagePoint, Quad)]) {
    if items.len() < 2 {
        return;
    }
    let mut geom: Vec<(PagePoint, PagePoint, f32, f32, f32, f32, f32)> = items
        .iter()
        .map(|(dir, q)| {
            let (u, n) = line_axes(*dir);
            let u0 = dot(q.ul, u).min(dot(q.ll, u));
            let u1 = dot(q.ur, u).max(dot(q.lr, u));
            let top = dot(q.ul, n).min(dot(q.ur, n));
            let bottom = dot(q.ll, n).max(dot(q.lr, n));
            let orig_h = (bottom - top).max(0.0);
            (u, n, u0, u1, top, bottom, orig_h)
        })
        .collect();

    for i in 0..geom.len() {
        for j in (i + 1)..geom.len() {
            let (u_a, n_a, u0_a, u1_a, top_a, bot_a, orig_h_a) = geom[i];
            let (u_b, _n_b, u0_b, u1_b, top_b, bot_b, orig_h_b) = geom[j];
            // Must share the same text baseline direction.
            if dot(u_a, u_b) < 0.98 {
                continue;
            }
            // Project B onto A's exact axes to check horizontal overlap & vertical stacking.
            let q_b = &items[j].1;
            let bu0 = dot(q_b.ul, u_a).min(dot(q_b.ll, u_a));
            let bu1 = dot(q_b.ur, u_a).max(dot(q_b.lr, u_a));
            if u1_a.min(bu1) <= u0_a.max(bu0) {
                continue;
            }
            let avg_h = ((orig_h_a + orig_h_b) * 0.5).max(1.0);
            let center_a = (top_a + bot_a) * 0.5;
            let center_b = (top_b + bot_b) * 0.5;
            // Only separate vertically stacked lines (not split fragments on the same baseline).
            if (center_b - center_a).abs() < avg_h * 0.35 {
                continue;
            }
            let (upper_idx, lower_idx) = if center_a <= center_b { (i, j) } else { (j, i) };
            let (_, _, _, _, u_top, u_bot, u_orig_h) = geom[upper_idx];
            let (_, _, _, _, l_top, l_bot, l_orig_h) = geom[lower_idx];
            let min_gap = (avg_h * LINE_GAP_RATIO).clamp(MIN_LINE_GAP_PT, MAX_LINE_GAP_PT);
            if l_top - u_bot >= min_gap {
                continue;
            }
            let mid = (u_bot + l_top) * 0.5;
            let min_u_bot = u_top + u_orig_h * MIN_RETAINED_HEIGHT_RATIO;
            let max_l_top = l_bot - l_orig_h * MIN_RETAINED_HEIGHT_RATIO;
            let mut new_u_bot = (mid - min_gap * 0.5).max(min_u_bot).min(u_bot);
            let mut new_l_top = (mid + min_gap * 0.5).min(max_l_top).max(l_top);
            // Guarantee zero overlap even when lines are extraordinarily tight.
            if new_u_bot > new_l_top {
                let split = (new_u_bot + new_l_top) * 0.5;
                new_u_bot = split.max(u_top + 0.5);
                new_l_top = split.min(l_bot - 0.5).max(new_u_bot);
            }
            geom[upper_idx].5 = new_u_bot;
            geom[lower_idx].4 = new_l_top;
            // Keep unused variable warnings away when axes match.
            let _ = (n_a, u0_b, u1_b);
        }
    }

    for (idx, (_, quad)) in items.iter_mut().enumerate() {
        let (u, n, u0, u1, top, bottom, _) = geom[idx];
        *quad = Quad {
            ul: point_from_axes(u, n, u0, top),
            ur: point_from_axes(u, n, u1, top),
            ll: point_from_axes(u, n, u0, bottom),
            lr: point_from_axes(u, n, u1, bottom),
        };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ecclesia_mupdf::TextBlock;

    use super::*;

    /// A page laid out like a monospaced printout: each block a list of lines, each character 10 pt wide and 12 pt
    /// tall, lines 20 pt apart, blocks 20 pt further apart.
    pub(crate) fn page(blocks: &[&[&str]]) -> PageText {
        let mut layout = TextLayout::default();
        let mut y = 0.0;
        for (b, lines) in blocks.iter().enumerate() {
            let first_line = layout.lines.len();
            for text in *lines {
                let first_char = layout.chars.len();
                for (x, c) in text.chars().enumerate() {
                    let x0 = x as f32 * 10.0;
                    let at = |x, y| PagePoint { x, y };
                    layout.chars.push(TextChar {
                        c,
                        quad: Quad {
                            ul: at(x0, y),
                            ur: at(x0 + 10.0, y),
                            ll: at(x0, y + 12.0),
                            lr: at(x0 + 10.0, y + 12.0),
                        },
                        size: 12.0,
                    });
                }
                let width = text.chars().count() as f32 * 10.0;
                layout.lines.push(TextLine {
                    bbox: PageRect {
                        x0: 0.0,
                        y0: y,
                        x1: width,
                        y1: y + 12.0,
                    },
                    dir: PagePoint { x: 1.0, y: 0.0 },
                    vertical: false,
                    joined: text.ends_with('-'),
                    block: b,
                    chars: first_char..layout.chars.len(),
                });
                y += 20.0;
            }
            layout.blocks.push(TextBlock {
                bbox: PageRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 0.0,
                    y1: 0.0,
                },
                lines: first_line..layout.lines.len(),
            });
            y += 20.0;
        }
        PageText::new(layout)
    }

    fn at(x: f32, y: f32) -> PagePoint {
        PagePoint { x, y }
    }

    #[test]
    fn the_caret_falls_between_the_characters_either_side_of_the_pointer() {
        let text = page(&[&["hello world", "second"]]);
        assert_eq!(text.caret(at(0.0, 6.0)), Some(0));
        assert_eq!(text.caret(at(14.0, 6.0)), Some(1), "left half of the e");
        assert_eq!(text.caret(at(16.0, 6.0)), Some(2), "right half of the e");
        assert_eq!(
            text.caret(at(500.0, 6.0)),
            Some(11),
            "past the end of the line"
        );
        assert_eq!(
            text.caret(at(5.0, 26.0)),
            Some(11),
            "the s of the second line"
        );
        assert_eq!(
            text.caret(at(15.0, 15.0)),
            Some(1),
            "just under the first line, nearer it"
        );
        assert_eq!(PageText::default().caret(at(0.0, 0.0)), None);
    }

    #[test]
    fn the_pointer_is_over_text_on_a_line_or_just_beside_it() {
        let text = page(&[&["hello"]]);
        assert!(text.is_over_text(at(25.0, 6.0)));
        assert!(
            text.is_over_text(at(52.0, 6.0)),
            "within a quarter line of the end"
        );
        assert!(!text.is_over_text(at(80.0, 6.0)));
        assert!(!text.is_over_text(at(25.0, 40.0)));
    }

    #[test]
    fn words_lines_and_paragraphs_snap_around_a_character() {
        let text = page(&[&["don't stop,  now", "next"], &["block two"]]);
        assert_eq!(text.unit(1, Granularity::Word), 0..5, "don't");
        assert_eq!(text.unit(10, Granularity::Word), 10..11, "the comma alone");
        assert_eq!(text.unit(11, Granularity::Word), 11..13, "both spaces");
        assert_eq!(
            text.unit(14, Granularity::Word),
            13..16,
            "now, which ends the line"
        );
        assert_eq!(
            text.unit(16, Granularity::Word),
            16..20,
            "next, on its own line"
        );
        assert_eq!(text.unit(3, Granularity::Char), 3..4);
        assert_eq!(text.unit(17, Granularity::Line), 16..20);
        assert_eq!(text.unit(17, Granularity::Paragraph), 0..20);
        assert_eq!(text.unit(22, Granularity::Paragraph), 20..29);
    }

    #[test]
    fn a_highlight_is_one_quad_per_line() {
        let text = page(&[&["hello world", "second"]]);
        let quads = text.highlight(6..13);
        assert_eq!(quads.len(), 2);
        assert_eq!((quads[0].ul, quads[0].lr), (at(60.0, 0.0), at(110.0, 12.0)));
        assert_eq!((quads[1].ul, quads[1].lr), (at(0.0, 20.0), at(20.0, 32.0)));
        assert!(text.highlight(3..3).is_empty());
    }

    #[test]
    fn copied_text_breaks_lines_and_separates_blocks() {
        let text = page(&[&["hello world", "second"], &["third"]]);
        assert_eq!(text.text(6..13), "world\nse");
        assert_eq!(text.text(0..text.len()), "hello world\nsecond\n\nthird");
        assert_eq!(text.text(2..2), "");
    }

    #[test]
    fn a_word_hyphenated_across_lines_is_copied_whole() {
        let text = page(&[&["the ver-", "sion is"]]);
        assert_eq!(text.text(0..text.len()), "the version is");
        assert_eq!(text.text(4..10), "versi", "a selection across the join");
    }

    #[test]
    fn the_nearest_character_is_the_one_under_the_pointer() {
        let text = page(&[&["hello"]]);
        assert_eq!(text.nearest_char(at(16.0, 6.0)), Some(1));
        assert_eq!(text.nearest_char(at(99.0, 6.0)), Some(4));
    }

    /// Helper creating custom-positioned lines for overlap & mixed-height highlight tests.
    fn custom_page(lines_spec: &[(&str, f32, f32, f32)]) -> PageText {
        let mut layout = TextLayout::default();
        for &(text, x_start, y0, y1) in lines_spec {
            let first = layout.chars.len();
            for (i, c) in text.chars().enumerate() {
                let x0 = x_start + i as f32 * 8.0;
                layout.chars.push(TextChar {
                    c,
                    quad: Quad {
                        ul: at(x0, y0),
                        ur: at(x0 + 8.0, y0),
                        ll: at(x0, y1),
                        lr: at(x0 + 8.0, y1),
                    },
                    size: y1 - y0,
                });
            }
            let width = text.chars().count() as f32 * 8.0;
            layout.lines.push(TextLine {
                bbox: PageRect {
                    x0: x_start,
                    y0,
                    x1: x_start + width,
                    y1,
                },
                dir: at(1.0, 0.0),
                vertical: false,
                joined: false,
                block: 0,
                chars: first..layout.chars.len(),
            });
        }
        layout.blocks.push(TextBlock {
            bbox: PageRect {
                x0: 0.0,
                y0: 0.0,
                x1: 500.0,
                y1: 500.0,
            },
            lines: 0..layout.lines.len(),
        });
        PageText::new(layout)
    }

    #[test]
    fn tight_multi_line_highlights_never_overlap_or_clamp_together() {
        // Three tightly leaded lines where font ascent/descent boxes overlap by 2.0 pt each.
        let text = custom_page(&[
            (
                "Keywords Moment-of-Fluid Surface tension",
                10.0,
                100.0,
                113.5,
            ),
            (
                "Deforming boundaries with change in topology",
                10.0,
                111.5,
                125.0,
            ),
            ("dimensional axisymmetric 3D", 10.0, 123.0, 136.5),
        ]);
        let quads = text.highlight(0..text.len());
        assert_eq!(quads.len(), 3);
        for pair in quads.windows(2) {
            let upper_bottom = pair[0].ll.y.max(pair[0].lr.y);
            let lower_top = pair[1].ul.y.min(pair[1].ur.y);
            assert!(
                lower_top - upper_bottom >= MIN_LINE_GAP_PT - 0.01,
                "lines must stay cleanly separated without clamping: upper_bottom={upper_bottom}, lower_top={lower_top}"
            );
        }
    }

    #[test]
    fn mixed_font_size_on_a_line_stays_level() {
        let mut text = custom_page(&[("Keywords Moment-of-Fluid", 10.0, 100.0, 112.0)]);
        // Make the opening bold word taller than the rest of the line.
        for ch in &mut text.layout.chars[0..8] {
            ch.quad.ul.y = 97.0;
            ch.quad.ur.y = 97.0;
            ch.quad.ll.y = 115.0;
            ch.quad.lr.y = 115.0;
        }
        let quads = text.highlight(0..text.len());
        assert_eq!(quads.len(), 1);
        assert_eq!(quads[0].ul.y, quads[0].ur.y, "top edge must stay level");
        assert_eq!(quads[0].ll.y, quads[0].lr.y, "bottom edge must stay level");
        assert_eq!(quads[0].ul.y, 100.0);
        assert_eq!(quads[0].ll.y, 112.0);
    }

    #[test]
    fn two_column_lines_are_not_trimmed_against_each_other() {
        // Left column and right column at overlapping Y positions must not trim each other.
        let text = custom_page(&[
            ("Left column line", 20.0, 100.0, 114.0),
            ("Right column line", 300.0, 108.0, 122.0),
        ]);
        let quads = text.highlight(0..text.len());
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[0].ll.y, 114.0);
        assert_eq!(quads[1].ul.y, 108.0);
    }
}
