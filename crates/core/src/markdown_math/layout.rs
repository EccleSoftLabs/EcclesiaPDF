//! TeX box-model layout engine and vector SVG emitter for LaTeX math expressions.
//!
//! Converts a parsed [`MathNode`] AST into positioned [`DrawOp`] primitives inside a [`MathBox`]
//! whose baseline sits at `y = 0.0` (with `-y` upward and `+y` downward), then serializes the
//! result into self-contained, baseline-aligned vector `<svg>` markup tailored for MuPDF's
//! `fz_story` HTML/SVG renderer.

use std::fmt::Write as _;

use super::parser::{AccentKind, DelimKind, FontVariant, MathNode, MathStyle, MatrixKind};
use super::symbols::AtomKind;

/// Default ink color for rendered math text and vector strokes.
const DEFAULT_MATH_COLOR: &str = "#1c1f24";

/// Maximum AST recursion depth to guard against pathologically nested formulas.
const MAX_LAYOUT_DEPTH: usize = 64;

/// Safe top/bottom padding in points added to final SVG bounds so strokes and diacritics
/// never clip against the viewBox edges.
const SVG_VERTICAL_PAD_PT: f32 = 0.85;

/// Safe left/right padding in points added to final SVG bounds.
const SVG_HORIZONTAL_PAD_PT: f32 = 0.6;

/// Mathematical axis height as a fraction of the active font size.
const MATH_AXIS_RATIO: f32 = 0.28;

/// Internal `Copy` math style mirroring [`MathStyle`] without relying on external derives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Display,
    Text,
    Script,
    ScriptScript,
}

impl Style {
    fn from_ast(s: &MathStyle) -> Self {
        match s {
            MathStyle::Display => Self::Display,
            MathStyle::Text => Self::Text,
            MathStyle::Script => Self::Script,
            MathStyle::ScriptScript => Self::ScriptScript,
        }
    }

    fn scale(self) -> f32 {
        match self {
            Self::Display | Self::Text => 1.0,
            Self::Script => 0.72,
            Self::ScriptScript => 0.56,
        }
    }

    fn frac_child(self) -> Self {
        match self {
            Self::Display => Self::Text,
            Self::Text => Self::Script,
            Self::Script | Self::ScriptScript => Self::ScriptScript,
        }
    }

    fn script_child(self) -> Self {
        match self {
            Self::Display | Self::Text => Self::Script,
            Self::Script | Self::ScriptScript => Self::ScriptScript,
        }
    }
}

/// Internal `Copy` font variant mirroring [`FontVariant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Normal,
    Roman,
    Bold,
    Italic,
    BoldItalic,
    Sans,
    Mono,
    Blackboard,
    Calligraphic,
    Fraktur,
}

impl Variant {
    fn from_ast(v: &FontVariant) -> Self {
        match v {
            FontVariant::Normal => Self::Normal,
            FontVariant::Roman => Self::Roman,
            FontVariant::Bold => Self::Bold,
            FontVariant::Italic => Self::Italic,
            FontVariant::BoldItalic => Self::BoldItalic,
            FontVariant::Sans => Self::Sans,
            FontVariant::Mono => Self::Mono,
            FontVariant::Blackboard => Self::Blackboard,
            FontVariant::Calligraphic => Self::Calligraphic,
            FontVariant::Fraktur => Self::Fraktur,
        }
    }
}

/// Internal `Copy` atom class for TeX inter-atom spacing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Atom {
    Ord,
    Bin,
    Rel,
    Op,
    Open,
    Close,
    Punct,
    Space,
}

impl Atom {
    fn from_ast(k: &AtomKind) -> Self {
        match k {
            AtomKind::Ord => Self::Ord,
            AtomKind::Bin => Self::Bin,
            AtomKind::Rel => Self::Rel,
            AtomKind::Op => Self::Op,
            AtomKind::Open => Self::Open,
            AtomKind::Close => Self::Close,
            AtomKind::Punct => Self::Punct,
        }
    }
}

/// Font family emitted on SVG `<text>` elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontFamily {
    Serif,
    Sans,
    Mono,
}

impl FontFamily {
    fn as_svg_attr(self) -> &'static str {
        match self {
            Self::Serif => "serif",
            Self::Sans => "sans-serif",
            Self::Mono => "monospace",
        }
    }
}

/// Structured SVG path segment so nested [`MathBox`]es can be translated cleanly before emission.
#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
enum PathCmd {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
}

impl PathCmd {
    fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            Self::MoveTo(x, y) | Self::LineTo(x, y) => {
                *x += dx;
                *y += dy;
            }
            Self::QuadTo(x1, y1, x, y) => {
                *x1 += dx;
                *y1 += dy;
                *x += dx;
                *y += dy;
            }
            Self::CubicTo(x1, y1, x2, y2, x, y) => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
                *x += dx;
                *y += dy;
            }
        }
    }
}

/// Vector drawing operation positioned in baseline-relative coordinates (`y = 0` is baseline,
/// `-y` is up, `+y` is down).
#[derive(Debug, Clone)]
enum DrawOp {
    Text {
        x: f32,
        y: f32,
        text: String,
        font_size: f32,
        family: FontFamily,
        italic: bool,
        bold: bool,
        color: String,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        color: String,
    },
    Path {
        cmds: Vec<PathCmd>,
        stroke_width: f32,
        color: String,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        stroke_width: f32,
        color: String,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        color: String,
    },
}

impl DrawOp {
    fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            Self::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Self::Line { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            Self::Path { cmds, .. } => {
                for cmd in cmds {
                    cmd.translate(dx, dy);
                }
            }
            Self::Rect { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Self::Circle { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
        }
    }
}

/// Laid-out mathematical box with baseline at `y = 0.0`.
#[derive(Debug, Clone)]
struct MathBox {
    /// Horizontal advance width in points (may be slightly negative for `\!`).
    width: f32,
    /// Extent above baseline (`y = 0`), non-negative.
    ascent: f32,
    /// Extent below baseline (`y = 0`), non-negative.
    descent: f32,
    /// Positioned drawing operations relative to `(0, 0)`.
    ops: Vec<DrawOp>,
}

impl MathBox {
    fn empty() -> Self {
        Self {
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            ops: Vec::new(),
        }
    }

    fn place_into(mut self, dst: &mut Vec<DrawOp>, dx: f32, dy: f32) {
        if dx != 0.0 || dy != 0.0 {
            for op in &mut self.ops {
                op.translate(dx, dy);
            }
        }
        dst.extend(self.ops);
    }
}

/// Inherited layout parameters passed down the AST.
#[derive(Debug, Clone)]
struct LayoutCtx {
    base_pt: f32,
    style: Style,
    variant: Variant,
    color: String,
    depth: usize,
}

impl LayoutCtx {
    fn new(base_pt: f32, style: Style) -> Self {
        let clamped_pt = if base_pt.is_finite() {
            base_pt.clamp(6.0, 48.0)
        } else {
            12.0
        };
        Self {
            base_pt: clamped_pt,
            style,
            variant: Variant::Normal,
            color: DEFAULT_MATH_COLOR.to_owned(),
            depth: 0,
        }
    }

    fn font_size(&self) -> f32 {
        self.base_pt * self.style.scale()
    }

    fn with_style(&self, style: Style) -> Self {
        Self {
            base_pt: self.base_pt,
            style,
            variant: self.variant,
            color: self.color.clone(),
            depth: self.depth + 1,
        }
    }

    fn with_variant(&self, variant: Variant) -> Self {
        Self {
            base_pt: self.base_pt,
            style: self.style,
            variant,
            color: self.color.clone(),
            depth: self.depth + 1,
        }
    }

    fn with_color(&self, color: String) -> Self {
        Self {
            base_pt: self.base_pt,
            style: self.style,
            variant: self.variant,
            color,
            depth: self.depth + 1,
        }
    }

    fn deeper(&self) -> Self {
        Self {
            base_pt: self.base_pt,
            style: self.style,
            variant: self.variant,
            color: self.color.clone(),
            depth: self.depth + 1,
        }
    }
}

/// Lays out a parsed [`MathNode`] and renders an inline baseline-aligned `<svg>` string.
pub(crate) fn render_inline_svg(
    node: &MathNode,
    base_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let ctx = LayoutCtx::new(base_pt, Style::Text);
    let mbox = layout_node(node, &ctx);
    emit_inline_svg(&mbox, ctx.base_pt, math_font_family)
}

/// Lays out a parsed [`MathNode`] and renders a centered `<div class="math-block"><svg>...</svg></div>`
/// string, scaling down smoothly if the natural equation width exceeds `max_width_pt`.
pub(crate) fn render_display_svg(
    node: &MathNode,
    base_pt: f32,
    max_width_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let ctx = LayoutCtx::new(base_pt, Style::Display);
    let mbox = layout_node(node, &ctx);
    emit_display_svg(&mbox, ctx.base_pt, max_width_pt, math_font_family)
}

/// Lays out a single [`MathNode`] into a [`MathBox`].
fn layout_node(node: &MathNode, ctx: &LayoutCtx) -> MathBox {
    if ctx.depth >= MAX_LAYOUT_DEPTH {
        return MathBox::empty();
    }

    match node {
        MathNode::Row(items) => layout_row(items, ctx),
        MathNode::Symbol {
            text,
            kind: _,
            italic,
            bold,
            mono,
            sans,
        } => layout_symbol(text, *italic, *bold, *mono, *sans, ctx),
        MathNode::Text(text) => layout_text(text, ctx),
        MathNode::Space(em) => layout_space(*em, ctx),
        MathNode::Frac {
            num,
            den,
            bar,
            force_style,
        } => layout_frac(num, den, *bar, force_style.as_ref(), ctx),
        MathNode::Sqrt { index, radicand } => layout_sqrt(index.as_deref(), radicand, ctx),
        MathNode::Scripts {
            base,
            sub,
            sup,
            limits,
        } => layout_scripts(base, sub.as_deref(), sup.as_deref(), *limits, ctx),
        MathNode::BigOp {
            glyph,
            is_text_op,
            default_limits: _,
        } => layout_big_op(glyph, *is_text_op, ctx),
        MathNode::Delimited {
            left,
            right,
            body,
            min_scale,
        } => {
            let body_box = layout_node(body, &ctx.deeper());
            wrap_delimiters(body_box, left, right, *min_scale, ctx)
        }
        MathNode::Accent { kind, body } => layout_accent(kind, body, ctx),
        MathNode::OverUnder { base, over, under } => {
            layout_over_under(base, over.as_deref(), under.as_deref(), ctx)
        }
        MathNode::Matrix {
            kind,
            rows,
            col_aligns,
        } => layout_matrix(kind, rows, col_aligns, ctx),
        MathNode::Styled { variant, body } => {
            let next_ctx = ctx.with_variant(Variant::from_ast(variant));
            layout_node(body, &next_ctx)
        }
        MathNode::Color { color, body } => {
            let safe = sanitize_color(color, &ctx.color);
            let next_ctx = ctx.with_color(safe);
            layout_node(body, &next_ctx)
        }
        MathNode::Boxed(body) => layout_boxed(body, ctx),
        MathNode::Phantom { body, zero_height } => {
            let inner = layout_node(body, &ctx.deeper());
            MathBox {
                width: inner.width.max(0.0),
                ascent: if *zero_height { 0.0 } else { inner.ascent },
                descent: if *zero_height { 0.0 } else { inner.descent },
                ops: Vec::new(),
            }
        }
        MathNode::StyleSwitch(_) => MathBox::empty(),
        MathNode::Tag(label) => layout_tag(label, ctx),
    }
}

/// Lays out a horizontal sequence of nodes applying TeX inter-atom spacing, unary operator
/// detection, inline `\displaystyle`/`\textstyle` switches, and trailing `\tag{...}` labels.
fn layout_row(items: &[MathNode], ctx: &LayoutCtx) -> MathBox {
    if items.is_empty() {
        return MathBox::empty();
    }

    let mut cur_ctx = ctx.deeper();
    let mut entries: Vec<(Atom, MathBox, f32, Style)> = Vec::with_capacity(items.len());
    let mut tags: Vec<String> = Vec::new();

    for item in items {
        match item {
            MathNode::StyleSwitch(st) => {
                cur_ctx.style = Style::from_ast(st);
            }
            MathNode::Tag(label) => {
                tags.push(label.clone());
            }
            _ => {
                let raw_atom = classify_atom(item);
                let b = layout_node(item, &cur_ctx);
                entries.push((raw_atom, b, cur_ctx.font_size(), cur_ctx.style));
            }
        }
    }

    // Resolve unary Bin operators (`-x`, `(-a)`, `x = -1`, `a + -b`) to Ord.
    let mut effective_atoms: Vec<Atom> = Vec::with_capacity(entries.len());
    let mut last_non_space: Option<Atom> = None;
    for (raw, _, _, _) in &entries {
        let mut eff = *raw;
        if eff == Atom::Bin {
            let is_unary = match last_non_space {
                None => true,
                Some(Atom::Bin | Atom::Rel | Atom::Open | Atom::Punct | Atom::Op) => true,
                Some(Atom::Ord | Atom::Close | Atom::Space) => false,
            };
            if is_unary {
                eff = Atom::Ord;
            }
        }
        effective_atoms.push(eff);
        if eff != Atom::Space {
            last_non_space = Some(eff);
        }
    }

    // If a Bin is the very last non-space atom, promote to Ord to avoid dangling spacing.
    if let Some(last_idx) = effective_atoms.iter().rposition(|&a| a != Atom::Space)
        && effective_atoms[last_idx] == Atom::Bin
    {
        effective_atoms[last_idx] = Atom::Ord;
    }

    let mut ops = Vec::new();
    let mut cursor_x = 0.0_f32;
    let mut max_x = 0.0_f32;
    let mut ascent = 0.0_f32;
    let mut descent = 0.0_f32;
    let mut prev_atom: Option<Atom> = None;

    for (idx, (_, mbox, item_sz, item_style)) in entries.into_iter().enumerate() {
        let cur_atom = effective_atoms[idx];
        if let Some(prev) = prev_atom {
            let gap_em = inter_atom_space_em(prev, cur_atom, item_style);
            cursor_x += gap_em * item_sz;
        }

        let item_w = mbox.width;
        ascent = ascent.max(mbox.ascent);
        descent = descent.max(mbox.descent);
        mbox.place_into(&mut ops, cursor_x, 0.0);
        cursor_x = (cursor_x + item_w).max(0.0);
        max_x = max_x.max(cursor_x);

        prev_atom = Some(cur_atom);
    }

    // Append any `\tag{...}` labels separated by generous display spacing.
    for tag in tags {
        let tag_box = layout_tag(&tag, &cur_ctx);
        let gap = 2.0 * cur_ctx.font_size();
        cursor_x += gap;
        ascent = ascent.max(tag_box.ascent);
        descent = descent.max(tag_box.descent);
        let tw = tag_box.width;
        tag_box.place_into(&mut ops, cursor_x, 0.0);
        cursor_x += tw;
        max_x = max_x.max(cursor_x);
    }

    MathBox {
        width: max_x,
        ascent,
        descent,
        ops,
    }
}

/// Determines the TeX atom class of a node for spacing calculations.
fn classify_atom(node: &MathNode) -> Atom {
    match node {
        MathNode::Symbol { kind, .. } => Atom::from_ast(kind),
        MathNode::BigOp { .. } => Atom::Op,
        MathNode::Space(_) | MathNode::StyleSwitch(_) | MathNode::Tag(_) => Atom::Space,
        MathNode::Scripts { base, .. } => classify_atom(base),
        MathNode::Styled { body, .. }
        | MathNode::Color { body, .. }
        | MathNode::Accent { body, .. } => classify_atom(body),
        MathNode::OverUnder { base, .. } => classify_atom(base),
        MathNode::Row(items) => {
            if items.len() == 1 {
                classify_atom(&items[0])
            } else {
                Atom::Ord
            }
        }
        MathNode::Text(_)
        | MathNode::Frac { .. }
        | MathNode::Sqrt { .. }
        | MathNode::Delimited { .. }
        | MathNode::Matrix { .. }
        | MathNode::Boxed(_)
        | MathNode::Phantom { .. } => Atom::Ord,
    }
}

/// Returns TeX-inspired horizontal space (in `em`) between two adjacent atoms.
fn inter_atom_space_em(prev: Atom, next: Atom, style: Style) -> f32 {
    if prev == Atom::Space || next == Atom::Space {
        return 0.0;
    }

    match style {
        Style::Display | Style::Text => {
            if prev == Atom::Rel && next != Atom::Close && next != Atom::Punct {
                return 0.28;
            }
            if next == Atom::Rel && prev != Atom::Open {
                return 0.28;
            }
            if prev == Atom::Bin || next == Atom::Bin {
                return 0.22;
            }
            if prev == Atom::Punct && next != Atom::Close {
                return 0.18;
            }
            if prev == Atom::Op && matches!(next, Atom::Ord | Atom::Op) {
                return 0.16;
            }
            if matches!(prev, Atom::Ord | Atom::Close) && next == Atom::Op {
                return 0.16;
            }
            if prev == Atom::Close && next == Atom::Open {
                return 0.04;
            }
            0.0
        }
        Style::Script | Style::ScriptScript => {
            if (prev == Atom::Rel && next != Atom::Close && next != Atom::Punct)
                || (next == Atom::Rel && prev != Atom::Open)
            {
                return 0.05;
            }
            if prev == Atom::Punct && next != Atom::Close {
                return 0.08;
            }
            0.0
        }
    }
}

/// Lays out a single math symbol applying inherited font variant overrides.
fn layout_symbol(
    text: &str,
    sym_italic: bool,
    sym_bold: bool,
    sym_mono: bool,
    sym_sans: bool,
    ctx: &LayoutCtx,
) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }

    let (rendered, family, italic, bold) = match ctx.variant {
        Variant::Normal => {
            let fam = if sym_mono {
                FontFamily::Mono
            } else if sym_sans {
                FontFamily::Sans
            } else {
                FontFamily::Serif
            };
            (text.to_owned(), fam, sym_italic, sym_bold)
        }
        Variant::Roman => (text.to_owned(), FontFamily::Serif, false, false),
        Variant::Bold => (text.to_owned(), FontFamily::Serif, false, true),
        Variant::Italic => (text.to_owned(), FontFamily::Serif, true, false),
        Variant::BoldItalic => (text.to_owned(), FontFamily::Serif, true, true),
        Variant::Sans => (text.to_owned(), FontFamily::Sans, false, false),
        Variant::Mono => (text.to_owned(), FontFamily::Mono, false, false),
        Variant::Blackboard => {
            return layout_blackboard_text(text, ctx);
        }
        Variant::Calligraphic => (text.to_owned(), FontFamily::Serif, true, true),
        Variant::Fraktur => (text.to_owned(), FontFamily::Serif, false, true),
    };

    make_text_box(rendered, ctx.font_size(), family, italic, bold, &ctx.color)
}

/// Renders `\mathbb{...}` (blackboard bold) using crisp vector double-struck paths for the common
/// mathematical sets (`R`, `C`, `N`, `Z`, `Q`, `P`, `E`, `F`, `H`, `1`) and upright bold serif for
/// any other character. Vector paths avoid MuPDF's stripped Unicode Letterlike/Math-Alphanumeric
/// subset so `\mathbb{R}` never renders blank on any theme (light, sepia, or dark).
fn layout_blackboard_text(text: &str, ctx: &LayoutCtx) -> MathBox {
    let sz = ctx.font_size();
    let mut ops = Vec::new();
    let mut x = 0.0_f32;
    let mut ascent = 0.72 * sz;
    let mut descent = 0.04 * sz;

    for ch in text.chars() {
        if let Some(glyph_box) = draw_blackboard_glyph(ch, sz, &ctx.color) {
            ascent = ascent.max(glyph_box.ascent);
            descent = descent.max(glyph_box.descent);
            let w = glyph_box.width;
            glyph_box.place_into(&mut ops, x, 0.0);
            x += w;
        } else {
            let b = make_text_box(
                ch.to_string(),
                sz,
                FontFamily::Serif,
                false,
                true,
                &ctx.color,
            );
            ascent = ascent.max(b.ascent);
            descent = descent.max(b.descent);
            let w = b.width;
            b.place_into(&mut ops, x, 0.0);
            x += w;
        }
    }

    MathBox {
        width: x,
        ascent,
        descent,
        ops,
    }
}

/// Draws a single vector double-struck (blackboard-bold) glyph in em-scaled coordinates
/// (`y = 0` baseline, `y = -0.68 * sz` cap height).
fn draw_blackboard_glyph(ch: char, sz: f32, color: &str) -> Option<MathBox> {
    let h = 0.68 * sz;
    let st = (0.056 * sz).max(0.55);
    let mut cmds: Vec<PathCmd> = Vec::new();
    let w_em: f32;

    match ch {
        'R' | 'ℝ' => {
            w_em = 0.72;
            let x0 = 0.07 * sz;
            let x1 = 0.20 * sz;
            let xr = 0.56 * sz;
            let mid = -0.34 * sz;
            // Double left vertical stem + serifs
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x1, 0.0),
                PathCmd::LineTo(x1, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, -h),
                PathCmd::LineTo(0.42 * sz, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, 0.0),
                PathCmd::LineTo(x1 + 0.05 * sz, 0.0),
                // Upper bowl
                PathCmd::MoveTo(0.42 * sz, -h),
                PathCmd::CubicTo(xr + 0.05 * sz, -h, xr + 0.05 * sz, mid, 0.40 * sz, mid),
                PathCmd::LineTo(x1, mid),
                // Double diagonal leg
                PathCmd::MoveTo(0.32 * sz, mid),
                PathCmd::LineTo(0.55 * sz, 0.0),
                PathCmd::MoveTo(0.43 * sz, mid),
                PathCmd::LineTo(0.66 * sz, 0.0),
                PathCmd::MoveTo(0.51 * sz, 0.0),
                PathCmd::LineTo(0.69 * sz, 0.0),
            ]);
        }
        'C' | 'ℂ' => {
            w_em = 0.68;
            // Outer C arc
            cmds.extend([
                PathCmd::MoveTo(0.61 * sz, -0.57 * sz),
                PathCmd::CubicTo(
                    0.52 * sz,
                    -0.71 * sz,
                    0.10 * sz,
                    -0.72 * sz,
                    0.08 * sz,
                    -0.34 * sz,
                ),
                PathCmd::CubicTo(
                    0.10 * sz,
                    0.04 * sz,
                    0.52 * sz,
                    0.03 * sz,
                    0.61 * sz,
                    -0.11 * sz,
                ),
                // Inner vertical double-stroke bar
                PathCmd::MoveTo(0.22 * sz, -0.62 * sz),
                PathCmd::LineTo(0.22 * sz, -0.06 * sz),
            ]);
        }
        'N' | 'ℕ' => {
            w_em = 0.74;
            let x0 = 0.08 * sz;
            let x1 = 0.19 * sz;
            let x2 = 0.62 * sz;
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x0, -h),
                PathCmd::LineTo(x2 - 0.10 * sz, 0.0),
                PathCmd::MoveTo(x1, -h),
                PathCmd::LineTo(x2, 0.0),
                PathCmd::LineTo(x2, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, -h),
                PathCmd::LineTo(x1 + 0.02 * sz, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, 0.0),
                PathCmd::LineTo(x0 + 0.08 * sz, 0.0),
                PathCmd::MoveTo(x2 - 0.07 * sz, -h),
                PathCmd::LineTo(x2 + 0.05 * sz, -h),
            ]);
        }
        'Z' | 'ℤ' => {
            w_em = 0.66;
            cmds.extend([
                PathCmd::MoveTo(0.08 * sz, -h),
                PathCmd::LineTo(0.58 * sz, -h),
                PathCmd::MoveTo(0.08 * sz, 0.0),
                PathCmd::LineTo(0.58 * sz, 0.0),
                // Double diagonal
                PathCmd::MoveTo(0.47 * sz, -h),
                PathCmd::LineTo(0.08 * sz, 0.0),
                PathCmd::MoveTo(0.58 * sz, -h),
                PathCmd::LineTo(0.19 * sz, 0.0),
            ]);
        }
        'Q' | 'ℚ' => {
            w_em = 0.74;
            cmds.extend([
                // Outer oval
                PathCmd::MoveTo(0.36 * sz, -h),
                PathCmd::CubicTo(0.66 * sz, -h, 0.66 * sz, 0.0, 0.36 * sz, 0.0),
                PathCmd::CubicTo(0.06 * sz, 0.0, 0.06 * sz, -h, 0.36 * sz, -h),
                // Inner double-stroke bar
                PathCmd::MoveTo(0.22 * sz, -0.61 * sz),
                PathCmd::LineTo(0.22 * sz, -0.07 * sz),
                // Tail
                PathCmd::MoveTo(0.44 * sz, -0.12 * sz),
                PathCmd::LineTo(0.66 * sz, 0.09 * sz),
            ]);
        }
        'P' | 'ℙ' => {
            w_em = 0.66;
            let x0 = 0.08 * sz;
            let x1 = 0.21 * sz;
            let mid = -0.32 * sz;
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x1, 0.0),
                PathCmd::LineTo(x1, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, -h),
                PathCmd::LineTo(0.42 * sz, -h),
                PathCmd::CubicTo(0.62 * sz, -h, 0.62 * sz, mid, 0.42 * sz, mid),
                PathCmd::LineTo(x1, mid),
                PathCmd::MoveTo(x0 - 0.03 * sz, 0.0),
                PathCmd::LineTo(x1 + 0.05 * sz, 0.0),
            ]);
        }
        'E' | '𝔼' => {
            w_em = 0.66;
            let x0 = 0.08 * sz;
            let x1 = 0.21 * sz;
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x1, 0.0),
                PathCmd::LineTo(x1, -h),
                PathCmd::MoveTo(x0, -h),
                PathCmd::LineTo(0.58 * sz, -h),
                PathCmd::MoveTo(x1, -0.35 * sz),
                PathCmd::LineTo(0.50 * sz, -0.35 * sz),
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(0.58 * sz, 0.0),
            ]);
        }
        'F' | '𝔽' => {
            w_em = 0.64;
            let x0 = 0.08 * sz;
            let x1 = 0.21 * sz;
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x1, 0.0),
                PathCmd::LineTo(x1, -h),
                PathCmd::MoveTo(x0, -h),
                PathCmd::LineTo(0.56 * sz, -h),
                PathCmd::MoveTo(x1, -0.35 * sz),
                PathCmd::LineTo(0.48 * sz, -0.35 * sz),
                PathCmd::MoveTo(x0 - 0.03 * sz, 0.0),
                PathCmd::LineTo(x1 + 0.05 * sz, 0.0),
            ]);
        }
        'H' | 'ℍ' => {
            w_em = 0.74;
            let x0 = 0.08 * sz;
            let x1 = 0.20 * sz;
            let x2 = 0.64 * sz;
            cmds.extend([
                PathCmd::MoveTo(x0, 0.0),
                PathCmd::LineTo(x0, -h),
                PathCmd::MoveTo(x1, 0.0),
                PathCmd::LineTo(x1, -h),
                PathCmd::MoveTo(x2, 0.0),
                PathCmd::LineTo(x2, -h),
                PathCmd::MoveTo(x1, -0.35 * sz),
                PathCmd::LineTo(x2, -0.35 * sz),
                PathCmd::MoveTo(x0 - 0.03 * sz, -h),
                PathCmd::LineTo(x1 + 0.04 * sz, -h),
                PathCmd::MoveTo(x0 - 0.03 * sz, 0.0),
                PathCmd::LineTo(x1 + 0.04 * sz, 0.0),
            ]);
        }
        '1' | '𝟙' => {
            w_em = 0.50;
            cmds.extend([
                PathCmd::MoveTo(0.20 * sz, 0.0),
                PathCmd::LineTo(0.20 * sz, -h),
                PathCmd::LineTo(0.08 * sz, -0.56 * sz),
                PathCmd::MoveTo(0.32 * sz, 0.0),
                PathCmd::LineTo(0.32 * sz, -h),
                PathCmd::MoveTo(0.10 * sz, 0.0),
                PathCmd::LineTo(0.42 * sz, 0.0),
            ]);
        }
        _ => return None,
    }

    let desc = if matches!(ch, 'Q' | 'ℚ') {
        0.12 * sz
    } else {
        0.04 * sz
    };

    Some(MathBox {
        width: w_em * sz,
        ascent: h + 0.04 * sz,
        descent: desc,
        ops: vec![DrawOp::Path {
            cmds,
            stroke_width: st,
            color: color.to_owned(),
        }],
    })
}

/// Lays out an upright text run (`\text{...}`, `\mathrm{...}`).
fn layout_text(text: &str, ctx: &LayoutCtx) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }
    let family = match ctx.variant {
        Variant::Mono => FontFamily::Mono,
        Variant::Sans => FontFamily::Sans,
        _ => FontFamily::Serif,
    };
    let bold = matches!(ctx.variant, Variant::Bold | Variant::BoldItalic);
    let italic = matches!(ctx.variant, Variant::Italic | Variant::BoldItalic);
    make_text_box(
        text.to_owned(),
        ctx.font_size(),
        family,
        italic,
        bold,
        &ctx.color,
    )
}

/// Lays out an explicit horizontal space (`\,`, `\;`, `\quad`, `\!`, etc.).
fn layout_space(em: f32, ctx: &LayoutCtx) -> MathBox {
    let sz = ctx.font_size();
    let w = if em.is_finite() {
        (em * sz).clamp(-1.5 * sz, 20.0 * sz)
    } else {
        0.0
    };
    MathBox {
        width: w,
        ascent: 0.0,
        descent: 0.0,
        ops: Vec::new(),
    }
}

/// Lays out an equation `\tag{...}` / `\tag*{...}` label in upright serif.
fn layout_tag(label: &str, ctx: &LayoutCtx) -> MathBox {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return MathBox::empty();
    }
    make_text_box(
        trimmed.to_owned(),
        ctx.font_size(),
        FontFamily::Serif,
        false,
        false,
        &ctx.color,
    )
}

/// Builds a [`MathBox`] for a single styled text string with calibrated glyph metrics.
fn make_text_box(
    text: String,
    font_size: f32,
    family: FontFamily,
    italic: bool,
    bold: bool,
    color: &str,
) -> MathBox {
    let width = measure_str_advance(&text, font_size, family, italic, bold);
    let (ascent, descent) = measure_str_vertical(&text, font_size);
    let ops = if text.trim().is_empty() {
        Vec::new()
    } else {
        vec![DrawOp::Text {
            x: 0.0,
            y: 0.0,
            text,
            font_size,
            family,
            italic,
            bold,
            color: color.to_owned(),
        }]
    };
    MathBox {
        width,
        ascent,
        descent,
        ops,
    }
}

/// Lays out a fraction (`\frac`, `\dfrac`, `\tfrac`, `\binom`, `\atop`).
fn layout_frac(
    num: &MathNode,
    den: &MathNode,
    bar: bool,
    force_style: Option<&MathStyle>,
    ctx: &LayoutCtx,
) -> MathBox {
    let frac_style = force_style.map(Style::from_ast).unwrap_or(ctx.style);
    let child_style = frac_style.frac_child();
    let child_ctx = ctx.with_style(child_style);

    let num_box = layout_node(num, &child_ctx);
    let den_box = layout_node(den, &child_ctx);

    let sz = ctx.base_pt * frac_style.scale();
    let axis = MATH_AXIS_RATIO * sz;
    let rule_thick = (0.052 * sz).max(0.55);
    let gap_num = if bar { 0.16 * sz } else { 0.14 * sz };
    let gap_den = if bar { 0.18 * sz } else { 0.14 * sz };
    let side_pad = 0.12 * sz;
    let outer_pad = 0.08 * sz;

    let inner_w = num_box.width.max(den_box.width).max(0.35 * sz);
    let bar_w = inner_w + 2.0 * side_pad;
    let total_w = bar_w + 2.0 * outer_pad;

    let num_x = outer_pad + (bar_w - num_box.width) * 0.5;
    let den_x = outer_pad + (bar_w - den_box.width) * 0.5;

    let num_y = -(axis + rule_thick * 0.5 + gap_num + num_box.descent);
    let den_y = -axis + rule_thick * 0.5 + gap_den + den_box.ascent;

    let ascent = (-num_y + num_box.ascent).max(axis + rule_thick);
    let descent = (den_y + den_box.descent).max(0.0);

    let mut ops = Vec::with_capacity(num_box.ops.len() + den_box.ops.len() + 1);
    num_box.place_into(&mut ops, num_x, num_y);
    den_box.place_into(&mut ops, den_x, den_y);

    if bar {
        ops.push(DrawOp::Line {
            x1: outer_pad,
            y1: -axis,
            x2: outer_pad + bar_w,
            y2: -axis,
            stroke_width: rule_thick,
            color: ctx.color.clone(),
        });
    }

    MathBox {
        width: total_w,
        ascent,
        descent,
        ops,
    }
}

/// Lays out a square root or n-th root (`\sqrt{x}`, `\sqrt[n]{x}`) with a crisp vector radical.
fn layout_sqrt(index: Option<&MathNode>, radicand: &MathNode, ctx: &LayoutCtx) -> MathBox {
    let rad = layout_node(radicand, &ctx.deeper());
    let sz = ctx.font_size();
    let stroke = (0.055 * sz).max(0.55);
    let pad_top = 0.16 * sz + stroke;
    let pad_inner = 0.12 * sz;
    let pad_right = 0.14 * sz;

    let top_y = -(rad.ascent.max(0.56 * sz) + pad_top);
    let bot_y = rad.descent.max(0.08 * sz);
    let rad_h = (bot_y - top_y).max(0.9 * sz);

    let sign_w = (0.52 * sz).max(0.24 * rad_h).min(1.15 * sz);
    let hook_y = bot_y - 0.42 * rad_h;

    let idx_box = index.map(|idx| layout_node(idx, &ctx.with_style(Style::ScriptScript)));
    let x0 = idx_box
        .as_ref()
        .map_or(0.0, |ib| (ib.width - 0.44 * sign_w).max(0.0));

    let rad_x = x0 + sign_w + pad_inner;
    let bar_end_x = rad_x + rad.width + pad_right;
    let total_w = bar_end_x + 0.08 * sz;

    let mut ops = Vec::with_capacity(rad.ops.len() + 4);
    let mut ascent = -top_y + stroke * 0.5;
    let descent = bot_y + stroke * 0.5;

    if let Some(ib) = idx_box {
        let idx_x = (x0 + 0.44 * sign_w - ib.width).max(0.0);
        let idx_y = hook_y - 0.10 * sz - ib.descent;
        ascent = ascent.max(-idx_y + ib.ascent);
        ib.place_into(&mut ops, idx_x, idx_y);
    }

    let cmds = vec![
        PathCmd::MoveTo(x0, hook_y + 0.09 * sz),
        PathCmd::LineTo(x0 + 0.22 * sign_w, hook_y),
        PathCmd::LineTo(x0 + 0.50 * sign_w, bot_y),
        PathCmd::LineTo(x0 + sign_w, top_y),
        PathCmd::LineTo(bar_end_x, top_y),
    ];
    ops.push(DrawOp::Path {
        cmds,
        stroke_width: stroke,
        color: ctx.color.clone(),
    });

    rad.place_into(&mut ops, rad_x, 0.0);

    MathBox {
        width: total_w,
        ascent,
        descent,
        ops,
    }
}

/// Lays out a large operator (`\sum`, `\prod`, `\int`) or text operator (`\sin`, `\lim`).
fn layout_big_op(glyph: &str, is_text_op: bool, ctx: &LayoutCtx) -> MathBox {
    let sz = ctx.font_size();
    if is_text_op {
        return make_text_box(
            glyph.to_owned(),
            sz,
            FontFamily::Serif,
            false,
            matches!(ctx.variant, Variant::Bold | Variant::BoldItalic),
            &ctx.color,
        );
    }

    let op_scale = match ctx.style {
        Style::Display => 1.55,
        Style::Text => 1.15,
        Style::Script | Style::ScriptScript => 1.05,
    };
    let op_sz = sz * op_scale;
    let width = measure_str_advance(glyph, op_sz, FontFamily::Serif, false, false);

    // Center the big operator visually on the math axis (`-MATH_AXIS_RATIO * sz`).
    let shift_y = MATH_AXIS_RATIO * (op_sz - sz);
    let ascent = (0.50 * op_sz + MATH_AXIS_RATIO * sz).max(0.75 * sz);
    let descent = (0.50 * op_sz - MATH_AXIS_RATIO * sz).max(0.20 * sz);

    let ops = vec![DrawOp::Text {
        x: 0.0,
        y: shift_y,
        text: glyph.to_owned(),
        font_size: op_sz,
        family: FontFamily::Serif,
        italic: false,
        bold: false,
        color: ctx.color.clone(),
    }];

    MathBox {
        width,
        ascent,
        descent,
        ops,
    }
}

/// Lays out subscripts and superscripts, either stacked above/below (limits) or at the right edge.
fn layout_scripts(
    base: &MathNode,
    sub: Option<&MathNode>,
    sup: Option<&MathNode>,
    limits: Option<bool>,
    ctx: &LayoutCtx,
) -> MathBox {
    let base_box = layout_node(base, &ctx.deeper());
    let script_ctx = ctx.with_style(ctx.style.script_child());
    let sub_box = sub.map(|n| layout_node(n, &script_ctx));
    let sup_box = sup.map(|n| layout_node(n, &script_ctx));

    let sz = ctx.font_size();
    let force_brace_limits = is_brace_accent(base);
    let default_bigop_limits = has_default_limits(base);

    let use_limits = if force_brace_limits {
        true
    } else {
        match limits {
            Some(flag) => flag,
            None => default_bigop_limits && ctx.style == Style::Display,
        }
    };

    if use_limits {
        let gap = 0.16 * sz;
        let total_w = base_box
            .width
            .max(sup_box.as_ref().map_or(0.0, |b| b.width))
            .max(sub_box.as_ref().map_or(0.0, |b| b.width));

        let mut ops = Vec::new();
        let mut ascent = base_box.ascent;
        let mut descent = base_box.descent;

        let base_x = (total_w - base_box.width) * 0.5;
        let base_a = base_box.ascent;
        let base_d = base_box.descent;
        base_box.place_into(&mut ops, base_x, 0.0);

        if let Some(sb) = sup_box {
            let sx = (total_w - sb.width) * 0.5;
            let sy = -(base_a + gap + sb.descent);
            ascent = ascent.max(-sy + sb.ascent);
            sb.place_into(&mut ops, sx, sy);
        }

        if let Some(sb) = sub_box {
            let sx = (total_w - sb.width) * 0.5;
            let sy = base_d + gap + sb.ascent;
            descent = descent.max(sy + sb.descent);
            sb.place_into(&mut ops, sx, sy);
        }

        return MathBox {
            width: total_w,
            ascent,
            descent,
            ops,
        };
    }

    // Standard side-attached scripts (`x_i^2`, `\int_0^\infty`, inline big ops).
    let italic_base = is_italic_base(base, ctx.variant);
    let prime_sup = sup.is_some_and(is_prime_node);
    let x_sub = base_box.width + 0.03 * sz;
    let x_sup = base_box.width
        + if prime_sup {
            0.02 * sz
        } else if italic_base {
            0.09 * sz
        } else {
            0.03 * sz
        };

    let mut sup_y = if prime_sup {
        -(base_box.ascent * 0.42).max(0.28 * sz)
    } else {
        -(base_box.ascent * 0.60).max(0.40 * sz)
    };
    let mut sub_y = (base_box.descent + 0.18 * sz).max(0.24 * sz);

    // Prevent vertical collision when both subscript and superscript are present.
    if let (Some(sup_b), Some(sub_b)) = (sup_box.as_ref(), sub_box.as_ref()) {
        let min_gap = 0.14 * sz;
        let sup_bottom = sup_y + sup_b.descent;
        let sub_top = sub_y - sub_b.ascent;
        let overlap = min_gap - (sub_top - sup_bottom);
        if overlap > 0.0 {
            sup_y -= overlap * 0.5;
            sub_y += overlap * 0.5;
        }
    }

    let mut ops = Vec::new();
    let mut ascent = base_box.ascent;
    let mut descent = base_box.descent;
    let mut max_x = base_box.width;

    base_box.place_into(&mut ops, 0.0, 0.0);

    if let Some(sb) = sup_box {
        ascent = ascent.max((-sup_y + sb.ascent).max(0.0));
        descent = descent.max((sup_y + sb.descent).max(0.0));
        max_x = max_x.max(x_sup + sb.width);
        sb.place_into(&mut ops, x_sup, sup_y);
    }

    if let Some(sb) = sub_box {
        ascent = ascent.max((-sub_y + sb.ascent).max(0.0));
        descent = descent.max((sub_y + sb.descent).max(0.0));
        max_x = max_x.max(x_sub + sb.width);
        sb.place_into(&mut ops, x_sub, sub_y);
    }

    MathBox {
        width: max_x + 0.04 * sz,
        ascent,
        descent,
        ops,
    }
}

fn has_default_limits(node: &MathNode) -> bool {
    match node {
        MathNode::BigOp { default_limits, .. } => *default_limits,
        MathNode::Styled { body, .. } | MathNode::Color { body, .. } => has_default_limits(body),
        MathNode::Row(items) if items.len() == 1 => has_default_limits(&items[0]),
        _ => false,
    }
}

fn is_prime_node(node: &MathNode) -> bool {
    match node {
        MathNode::Symbol { text, .. } => {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| matches!(c, '′' | '″' | '‴' | '⁗' | '\''))
        }
        MathNode::Row(items) => !items.is_empty() && items.iter().all(is_prime_node),
        _ => false,
    }
}

fn is_brace_accent(node: &MathNode) -> bool {
    match node {
        MathNode::Accent { kind, .. } => {
            matches!(kind, AccentKind::Overbrace | AccentKind::Underbrace)
        }
        MathNode::Styled { body, .. } | MathNode::Color { body, .. } => is_brace_accent(body),
        MathNode::Row(items) if items.len() == 1 => is_brace_accent(&items[0]),
        _ => false,
    }
}

fn is_italic_base(node: &MathNode, variant: Variant) -> bool {
    match variant {
        Variant::Italic | Variant::BoldItalic => return true,
        Variant::Normal => {}
        _ => return false,
    }
    match node {
        MathNode::Symbol { italic, .. } => *italic,
        MathNode::Styled { variant: v, body } => is_italic_base(body, Variant::from_ast(v)),
        MathNode::Color { body, .. } => is_italic_base(body, variant),
        MathNode::Row(items) => items.last().is_some_and(|n| is_italic_base(n, variant)),
        _ => false,
    }
}

/// Wraps a [`MathBox`] with vertically stretching vector delimiters centered on the math axis.
fn wrap_delimiters(
    body: MathBox,
    left: &DelimKind,
    right: &DelimKind,
    min_scale: f32,
    ctx: &LayoutCtx,
) -> MathBox {
    let sz = ctx.font_size();
    let axis = MATH_AXIS_RATIO * sz;

    let above_axis = (body.ascent - axis).max(0.46 * sz);
    let below_axis = (body.descent + axis).max(0.46 * sz);
    let min_half = min_scale.max(1.0) * 0.56 * sz;
    let half_h = (above_axis.max(below_axis) + 0.08 * sz).max(min_half);

    let top_y = -axis - half_h;
    let bot_y = -axis + half_h;

    let mut ops = Vec::with_capacity(body.ops.len() + 6);
    let mut x = 0.0_f32;
    let inner_pad = 0.08 * sz;

    if !matches!(left, DelimKind::None) {
        let lw = draw_delimiter(&mut ops, left, x, top_y, bot_y, sz, &ctx.color);
        x += lw + inner_pad;
    }

    let body_w = body.width;
    let body_a = body.ascent;
    let body_d = body.descent;
    body.place_into(&mut ops, x, 0.0);
    x += body_w;

    if !matches!(right, DelimKind::None) {
        x += inner_pad;
        let rw = draw_delimiter(&mut ops, right, x, top_y, bot_y, sz, &ctx.color);
        x += rw;
    }

    let delim_ascent = if matches!(left, DelimKind::None) && matches!(right, DelimKind::None) {
        0.0
    } else {
        (-top_y).max(0.0) + 0.04 * sz
    };
    let delim_descent = if matches!(left, DelimKind::None) && matches!(right, DelimKind::None) {
        0.0
    } else {
        bot_y.max(0.0) + 0.04 * sz
    };

    MathBox {
        width: x,
        ascent: body_a.max(delim_ascent),
        descent: body_d.max(delim_descent),
        ops,
    }
}

/// Appends vector drawing ops for a single stretching delimiter and returns its horizontal width.
fn draw_delimiter(
    ops: &mut Vec<DrawOp>,
    kind: &DelimKind,
    x: f32,
    top_y: f32,
    bot_y: f32,
    sz: f32,
    color: &str,
) -> f32 {
    let h = (bot_y - top_y).max(0.8 * sz);
    let mid_y = (top_y + bot_y) * 0.5;
    let stroke = (0.056 * sz * (h / sz).powf(0.14)).clamp(0.58, 1.35);
    let col = color.to_owned();

    match kind {
        DelimKind::None => 0.0,
        DelimKind::ParenLeft => {
            let w = (0.26 * sz + 0.055 * h).clamp(0.32 * sz, 0.72 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.86, top_y),
                    PathCmd::CubicTo(
                        x + w * 0.14,
                        top_y + h * 0.24,
                        x + w * 0.14,
                        bot_y - h * 0.24,
                        x + w * 0.86,
                        bot_y,
                    ),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::ParenRight => {
            let w = (0.26 * sz + 0.055 * h).clamp(0.32 * sz, 0.72 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.14, top_y),
                    PathCmd::CubicTo(
                        x + w * 0.86,
                        top_y + h * 0.24,
                        x + w * 0.86,
                        bot_y - h * 0.24,
                        x + w * 0.14,
                        bot_y,
                    ),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::BracketLeft => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.86, top_y),
                    PathCmd::LineTo(x + w * 0.22, top_y),
                    PathCmd::LineTo(x + w * 0.22, bot_y),
                    PathCmd::LineTo(x + w * 0.86, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::BracketRight => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.14, top_y),
                    PathCmd::LineTo(x + w * 0.78, top_y),
                    PathCmd::LineTo(x + w * 0.78, bot_y),
                    PathCmd::LineTo(x + w * 0.14, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::BraceLeft => {
            let w = (0.36 * sz + 0.045 * h).clamp(0.40 * sz, 0.84 * sz);
            let r = (h * 0.18).min(0.42 * sz);
            let spine = x + w * 0.48;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.88, top_y),
                    PathCmd::CubicTo(
                        spine,
                        top_y,
                        spine,
                        top_y + r * 0.5,
                        spine,
                        top_y + r * 1.25,
                    ),
                    PathCmd::LineTo(spine, mid_y - r),
                    PathCmd::CubicTo(
                        spine,
                        mid_y - r * 0.2,
                        x + w * 0.30,
                        mid_y,
                        x + w * 0.12,
                        mid_y,
                    ),
                    PathCmd::CubicTo(
                        x + w * 0.30,
                        mid_y,
                        spine,
                        mid_y + r * 0.2,
                        spine,
                        mid_y + r,
                    ),
                    PathCmd::LineTo(spine, bot_y - r * 1.25),
                    PathCmd::CubicTo(spine, bot_y - r * 0.5, spine, bot_y, x + w * 0.88, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::BraceRight => {
            let w = (0.36 * sz + 0.045 * h).clamp(0.40 * sz, 0.84 * sz);
            let r = (h * 0.18).min(0.42 * sz);
            let spine = x + w * 0.52;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.12, top_y),
                    PathCmd::CubicTo(
                        spine,
                        top_y,
                        spine,
                        top_y + r * 0.5,
                        spine,
                        top_y + r * 1.25,
                    ),
                    PathCmd::LineTo(spine, mid_y - r),
                    PathCmd::CubicTo(
                        spine,
                        mid_y - r * 0.2,
                        x + w * 0.70,
                        mid_y,
                        x + w * 0.88,
                        mid_y,
                    ),
                    PathCmd::CubicTo(
                        x + w * 0.70,
                        mid_y,
                        spine,
                        mid_y + r * 0.2,
                        spine,
                        mid_y + r,
                    ),
                    PathCmd::LineTo(spine, bot_y - r * 1.25),
                    PathCmd::CubicTo(spine, bot_y - r * 0.5, spine, bot_y, x + w * 0.12, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::Vert => {
            let w = 0.26 * sz;
            ops.push(DrawOp::Line {
                x1: x + w * 0.5,
                y1: top_y,
                x2: x + w * 0.5,
                y2: bot_y,
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::DoubleVert => {
            let w = 0.42 * sz;
            ops.push(DrawOp::Line {
                x1: x + w * 0.30,
                y1: top_y,
                x2: x + w * 0.30,
                y2: bot_y,
                stroke_width: stroke,
                color: col.clone(),
            });
            ops.push(DrawOp::Line {
                x1: x + w * 0.70,
                y1: top_y,
                x2: x + w * 0.70,
                y2: bot_y,
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::AngleLeft => {
            let w = (0.32 * sz + 0.045 * h).clamp(0.36 * sz, 0.72 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.84, top_y),
                    PathCmd::LineTo(x + w * 0.18, mid_y),
                    PathCmd::LineTo(x + w * 0.84, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::AngleRight => {
            let w = (0.32 * sz + 0.045 * h).clamp(0.36 * sz, 0.72 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.16, top_y),
                    PathCmd::LineTo(x + w * 0.82, mid_y),
                    PathCmd::LineTo(x + w * 0.16, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::FloorLeft => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.22, top_y),
                    PathCmd::LineTo(x + w * 0.22, bot_y),
                    PathCmd::LineTo(x + w * 0.86, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::FloorRight => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.78, top_y),
                    PathCmd::LineTo(x + w * 0.78, bot_y),
                    PathCmd::LineTo(x + w * 0.14, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::CeilLeft => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.86, top_y),
                    PathCmd::LineTo(x + w * 0.22, top_y),
                    PathCmd::LineTo(x + w * 0.22, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::CeilRight => {
            let w = (0.30 * sz + 0.02 * h).clamp(0.30 * sz, 0.52 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x + w * 0.14, top_y),
                    PathCmd::LineTo(x + w * 0.78, top_y),
                    PathCmd::LineTo(x + w * 0.78, bot_y),
                ],
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::Slash => {
            let w = (0.32 * sz + 0.04 * h).clamp(0.34 * sz, 0.74 * sz);
            ops.push(DrawOp::Line {
                x1: x + w * 0.14,
                y1: bot_y,
                x2: x + w * 0.86,
                y2: top_y,
                stroke_width: stroke,
                color: col,
            });
            w
        }
        DelimKind::Backslash => {
            let w = (0.32 * sz + 0.04 * h).clamp(0.34 * sz, 0.74 * sz);
            ops.push(DrawOp::Line {
                x1: x + w * 0.14,
                y1: top_y,
                x2: x + w * 0.86,
                y2: bot_y,
                stroke_width: stroke,
                color: col,
            });
            w
        }
    }
}

/// Lays out math accents, overlines, underlines, arrows, braces, and cancel slashes.
fn layout_accent(kind: &AccentKind, body: &MathNode, ctx: &LayoutCtx) -> MathBox {
    let body_box = layout_node(body, &ctx.deeper());
    let sz = ctx.font_size();
    let stroke = (0.052 * sz).max(0.55);

    let w = body_box.width.max(0.45 * sz);
    let body_x = (w - body_box.width) * 0.5;
    let cx = w * 0.5;
    let base_top = -(body_box.ascent.max(0.52 * sz) + 0.14 * sz);
    let base_bot = body_box.descent + 0.14 * sz;

    let mut ops = Vec::with_capacity(body_box.ops.len() + 4);
    let mut ascent = body_box.ascent;
    let mut descent = body_box.descent;
    body_box.place_into(&mut ops, body_x, 0.0);

    let col = ctx.color.clone();
    match kind {
        AccentKind::Hat => {
            let hw = 0.22 * sz;
            let h = 0.16 * sz;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(cx - hw, base_top),
                    PathCmd::LineTo(cx, base_top - h),
                    PathCmd::LineTo(cx + hw, base_top),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(base_top - h) + stroke);
        }
        AccentKind::WideHat => {
            let x0 = 0.03 * w;
            let x1 = 0.97 * w;
            let h = (0.16 * sz + 0.04 * w).min(0.36 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x0, base_top),
                    PathCmd::LineTo(cx, base_top - h),
                    PathCmd::LineTo(x1, base_top),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(base_top - h) + stroke);
        }
        AccentKind::Tilde => {
            let hw = 0.24 * sz;
            let y = base_top - 0.06 * sz;
            let amp = 0.10 * sz;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(cx - hw, y + amp * 0.4),
                    PathCmd::CubicTo(
                        cx - hw * 0.35,
                        y - amp * 1.4,
                        cx + hw * 0.35,
                        y + amp * 1.4,
                        cx + hw,
                        y - amp * 0.4,
                    ),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(y - amp) + stroke);
        }
        AccentKind::WideTilde => {
            let x0 = 0.03 * w;
            let x1 = 0.97 * w;
            let span = x1 - x0;
            let y = base_top - 0.08 * sz;
            let amp = 0.12 * sz;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x0, y + amp * 0.4),
                    PathCmd::CubicTo(
                        x0 + span * 0.33,
                        y - amp * 1.5,
                        x0 + span * 0.67,
                        y + amp * 1.5,
                        x1,
                        y - amp * 0.4,
                    ),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(y - amp) + stroke);
        }
        AccentKind::Bar => {
            let hw = (0.24 * sz).min(w * 0.46).max(0.18 * sz);
            let y = base_top - 0.04 * sz;
            ops.push(DrawOp::Line {
                x1: cx - hw,
                y1: y,
                x2: cx + hw,
                y2: y,
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-y + stroke);
        }
        AccentKind::Overline => {
            let y = base_top - 0.04 * sz;
            ops.push(DrawOp::Line {
                x1: 0.0,
                y1: y,
                x2: w,
                y2: y,
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-y + stroke);
        }
        AccentKind::Underline => {
            let y = base_bot + 0.04 * sz;
            ops.push(DrawOp::Line {
                x1: 0.0,
                y1: y,
                x2: w,
                y2: y,
                stroke_width: stroke,
                color: col,
            });
            descent = descent.max(y + stroke);
        }
        AccentKind::Vec => {
            let hw = 0.26 * sz;
            let y = base_top - 0.08 * sz;
            let barb = 0.11 * sz;
            ops.push(DrawOp::Line {
                x1: cx - hw,
                y1: y,
                x2: cx + hw,
                y2: y,
                stroke_width: stroke,
                color: col.clone(),
            });
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(cx + hw - barb, y - barb * 0.7),
                    PathCmd::LineTo(cx + hw, y),
                    PathCmd::LineTo(cx + hw - barb, y + barb * 0.7),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(y - barb) + stroke);
        }
        AccentKind::OverRightArrow => {
            let x0 = 0.02 * w;
            let x1 = 0.98 * w;
            let y = base_top - 0.09 * sz;
            let barb = 0.13 * sz;
            ops.push(DrawOp::Line {
                x1: x0,
                y1: y,
                x2: x1,
                y2: y,
                stroke_width: stroke,
                color: col.clone(),
            });
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x1 - barb, y - barb * 0.7),
                    PathCmd::LineTo(x1, y),
                    PathCmd::LineTo(x1 - barb, y + barb * 0.7),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(y - barb) + stroke);
        }
        AccentKind::OverLeftArrow => {
            let x0 = 0.02 * w;
            let x1 = 0.98 * w;
            let y = base_top - 0.09 * sz;
            let barb = 0.13 * sz;
            ops.push(DrawOp::Line {
                x1: x0,
                y1: y,
                x2: x1,
                y2: y,
                stroke_width: stroke,
                color: col.clone(),
            });
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(x0 + barb, y - barb * 0.7),
                    PathCmd::LineTo(x0, y),
                    PathCmd::LineTo(x0 + barb, y + barb * 0.7),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(y - barb) + stroke);
        }
        AccentKind::Dot => {
            let r = (0.068 * sz).max(0.65);
            let y = base_top - r;
            ops.push(DrawOp::Circle {
                cx,
                cy: y,
                r,
                color: col,
            });
            ascent = ascent.max(-(y - r) + 0.04 * sz);
        }
        AccentKind::DDot => {
            let r = (0.064 * sz).max(0.60);
            let y = base_top - r;
            let dx = 0.12 * sz;
            ops.push(DrawOp::Circle {
                cx: cx - dx,
                cy: y,
                r,
                color: col.clone(),
            });
            ops.push(DrawOp::Circle {
                cx: cx + dx,
                cy: y,
                r,
                color: col,
            });
            ascent = ascent.max(-(y - r) + 0.04 * sz);
        }
        AccentKind::DDDot => {
            let r = (0.058 * sz).max(0.55);
            let y = base_top - r;
            let dx = 0.18 * sz;
            for offset in [-dx, 0.0, dx] {
                ops.push(DrawOp::Circle {
                    cx: cx + offset,
                    cy: y,
                    r,
                    color: col.clone(),
                });
            }
            ascent = ascent.max(-(y - r) + 0.04 * sz);
        }
        AccentKind::Acute => {
            let dx = 0.10 * sz;
            let h = 0.16 * sz;
            ops.push(DrawOp::Line {
                x1: cx - dx * 0.6,
                y1: base_top,
                x2: cx + dx,
                y2: base_top - h,
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(base_top - h) + stroke);
        }
        AccentKind::Grave => {
            let dx = 0.10 * sz;
            let h = 0.16 * sz;
            ops.push(DrawOp::Line {
                x1: cx + dx * 0.6,
                y1: base_top,
                x2: cx - dx,
                y2: base_top - h,
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(base_top - h) + stroke);
        }
        AccentKind::Breve => {
            let hw = 0.22 * sz;
            let y = base_top - 0.14 * sz;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(cx - hw, y),
                    PathCmd::QuadTo(cx, base_top + 0.06 * sz, cx + hw, y),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-y + stroke);
        }
        AccentKind::Check => {
            let hw = 0.22 * sz;
            let h = 0.16 * sz;
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(cx - hw, base_top - h),
                    PathCmd::LineTo(cx, base_top),
                    PathCmd::LineTo(cx + hw, base_top - h),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-(base_top - h) + stroke);
        }
        AccentKind::Overbrace => {
            let bh = 0.34 * sz;
            let y_bot = base_top;
            let y_mid = base_top - bh * 0.5;
            let y_top = base_top - bh;
            let r = (w * 0.14).min(0.28 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(0.0, y_bot),
                    PathCmd::CubicTo(0.0, y_mid, r * 0.5, y_mid, r, y_mid),
                    PathCmd::LineTo(cx - r, y_mid),
                    PathCmd::CubicTo(cx - r * 0.2, y_mid, cx, y_mid - bh * 0.2, cx, y_top),
                    PathCmd::CubicTo(cx, y_mid - bh * 0.2, cx + r * 0.2, y_mid, cx + r, y_mid),
                    PathCmd::LineTo(w - r, y_mid),
                    PathCmd::CubicTo(w - r * 0.5, y_mid, w, y_mid, w, y_bot),
                ],
                stroke_width: stroke,
                color: col,
            });
            ascent = ascent.max(-y_top + stroke);
        }
        AccentKind::Underbrace => {
            let bh = 0.34 * sz;
            let y_top = base_bot;
            let y_mid = base_bot + bh * 0.5;
            let y_bot = base_bot + bh;
            let r = (w * 0.14).min(0.28 * sz);
            ops.push(DrawOp::Path {
                cmds: vec![
                    PathCmd::MoveTo(0.0, y_top),
                    PathCmd::CubicTo(0.0, y_mid, r * 0.5, y_mid, r, y_mid),
                    PathCmd::LineTo(cx - r, y_mid),
                    PathCmd::CubicTo(cx - r * 0.2, y_mid, cx, y_mid + bh * 0.2, cx, y_bot),
                    PathCmd::CubicTo(cx, y_mid + bh * 0.2, cx + r * 0.2, y_mid, cx + r, y_mid),
                    PathCmd::LineTo(w - r, y_mid),
                    PathCmd::CubicTo(w - r * 0.5, y_mid, w, y_mid, w, y_top),
                ],
                stroke_width: stroke,
                color: col,
            });
            descent = descent.max(y_bot + stroke);
        }
        AccentKind::Cancel => {
            let pad = 0.08 * sz;
            ops.push(DrawOp::Line {
                x1: 0.0,
                y1: descent + pad,
                x2: w,
                y2: -(ascent + pad),
                stroke_width: stroke,
                color: col,
            });
            ascent += pad + stroke * 0.5;
            descent += pad + stroke * 0.5;
        }
    }

    MathBox {
        width: w,
        ascent,
        descent,
        ops,
    }
}

/// Lays out `\overset`, `\underset`, and `\stackrel` by centering annotations above/below `base`.
fn layout_over_under(
    base: &MathNode,
    over: Option<&MathNode>,
    under: Option<&MathNode>,
    ctx: &LayoutCtx,
) -> MathBox {
    let base_box = layout_node(base, &ctx.deeper());
    let script_ctx = ctx.with_style(ctx.style.script_child());
    let over_box = over.map(|n| layout_node(n, &script_ctx));
    let under_box = under.map(|n| layout_node(n, &script_ctx));

    let gap = 0.15 * ctx.font_size();
    let total_w = base_box
        .width
        .max(over_box.as_ref().map_or(0.0, |b| b.width))
        .max(under_box.as_ref().map_or(0.0, |b| b.width));

    let mut ops = Vec::new();
    let base_a = base_box.ascent;
    let base_d = base_box.descent;
    let mut ascent = base_a;
    let mut descent = base_d;

    let base_x = (total_w - base_box.width) * 0.5;
    base_box.place_into(&mut ops, base_x, 0.0);

    if let Some(ob) = over_box {
        let ox = (total_w - ob.width) * 0.5;
        let oy = -(base_a + gap + ob.descent);
        ascent = ascent.max(-oy + ob.ascent);
        ob.place_into(&mut ops, ox, oy);
    }

    if let Some(ub) = under_box {
        let ux = (total_w - ub.width) * 0.5;
        let uy = base_d + gap + ub.ascent;
        descent = descent.max(uy + ub.descent);
        ub.place_into(&mut ops, ux, uy);
    }

    MathBox {
        width: total_w,
        ascent,
        descent,
        ops,
    }
}

/// Lays out matrices, `cases`, `align`/`aligned`, `gather`/`gathered`, and `array` grids.
fn layout_matrix(
    kind: &MatrixKind,
    rows: &[Vec<MathNode>],
    col_aligns: &[char],
    ctx: &LayoutCtx,
) -> MathBox {
    let cell_style = match kind {
        MatrixKind::Aligned | MatrixKind::Gathered | MatrixKind::Cases => ctx.style,
        _ => match ctx.style {
            Style::Display => Style::Text,
            other => other,
        },
    };
    let cell_ctx = ctx.with_style(cell_style);
    let sz = cell_ctx.font_size();

    let mut grid: Vec<Vec<MathBox>> = Vec::with_capacity(rows.len());
    let mut num_cols = 0usize;
    for row in rows {
        let mut laid_row = Vec::with_capacity(row.len());
        for cell in row {
            laid_row.push(layout_node(cell, &cell_ctx));
        }
        num_cols = num_cols.max(laid_row.len());
        grid.push(laid_row);
    }

    let mut col_widths = vec![0.0_f32; num_cols];
    let mut row_ascents = vec![0.72 * sz; grid.len()];
    let mut row_descents = vec![0.24 * sz; grid.len()];

    for (r, row) in grid.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            col_widths[c] = col_widths[c].max(cell.width);
            row_ascents[r] = row_ascents[r].max(cell.ascent);
            row_descents[r] = row_descents[r].max(cell.descent);
        }
    }

    let row_gap = match kind {
        MatrixKind::Aligned | MatrixKind::Gathered => 0.44 * sz,
        MatrixKind::Cases => 0.38 * sz,
        _ => 0.34 * sz,
    };

    // Compute horizontal column offsets.
    let mut col_xs = vec![0.0_f32; num_cols];
    let mut cursor_x = 0.0_f32;
    for c in 0..num_cols {
        col_xs[c] = cursor_x;
        cursor_x += col_widths[c];
        if c + 1 < num_cols {
            let col_gap = match kind {
                MatrixKind::Aligned => {
                    if c % 2 == 0 {
                        0.22 * sz
                    } else {
                        1.50 * sz
                    }
                }
                MatrixKind::Cases => 1.00 * sz,
                _ => 0.80 * sz,
            };
            cursor_x += col_gap;
        }
    }
    let total_w = cursor_x;

    let total_h: f32 = if grid.is_empty() {
        sz
    } else {
        row_ascents.iter().sum::<f32>()
            + row_descents.iter().sum::<f32>()
            + row_gap * (grid.len().saturating_sub(1) as f32)
    };

    let axis = MATH_AXIS_RATIO * ctx.font_size();
    let mut cursor_y = -axis - total_h * 0.5;
    let mut ops = Vec::new();

    for (r, row) in grid.into_iter().enumerate() {
        let baseline_y = cursor_y + row_ascents[r];
        for (c, cell) in row.into_iter().enumerate() {
            let align = col_aligns.get(c).copied().unwrap_or(match kind {
                MatrixKind::Aligned => {
                    if c % 2 == 0 {
                        'r'
                    } else {
                        'l'
                    }
                }
                MatrixKind::Cases => 'l',
                _ => 'c',
            });
            let cell_x = match align {
                'l' | 'L' => col_xs[c],
                'r' | 'R' => col_xs[c] + (col_widths[c] - cell.width),
                _ => col_xs[c] + (col_widths[c] - cell.width) * 0.5,
            };
            cell.place_into(&mut ops, cell_x, baseline_y);
        }
        cursor_y += row_ascents[r] + row_descents[r] + row_gap;
    }

    let content = MathBox {
        width: total_w,
        ascent: (total_h * 0.5 + axis).max(0.5 * sz),
        descent: (total_h * 0.5 - axis).max(0.2 * sz),
        ops,
    };

    let (left_delim, right_delim) = match kind {
        MatrixKind::Plain | MatrixKind::Aligned | MatrixKind::Gathered => {
            (DelimKind::None, DelimKind::None)
        }
        MatrixKind::Paren => (DelimKind::ParenLeft, DelimKind::ParenRight),
        MatrixKind::Bracket => (DelimKind::BracketLeft, DelimKind::BracketRight),
        MatrixKind::Brace => (DelimKind::BraceLeft, DelimKind::BraceRight),
        MatrixKind::Vert => (DelimKind::Vert, DelimKind::Vert),
        MatrixKind::DoubleVert => (DelimKind::DoubleVert, DelimKind::DoubleVert),
        MatrixKind::Cases => (DelimKind::BraceLeft, DelimKind::None),
    };

    if matches!(left_delim, DelimKind::None) && matches!(right_delim, DelimKind::None) {
        content
    } else {
        wrap_delimiters(content, &left_delim, &right_delim, 1.0, ctx)
    }
}

/// Lays out `\boxed{...}` with a crisp border rectangle and inner padding.
fn layout_boxed(body: &MathNode, ctx: &LayoutCtx) -> MathBox {
    let inner = layout_node(body, &ctx.deeper());
    let sz = ctx.font_size();
    let pad = 0.25 * sz;
    let stroke = (0.055 * sz).max(0.60);

    let rect_w = inner.width + 2.0 * pad;
    let rect_h = inner.ascent + inner.descent + 2.0 * pad;
    let rect_y = -(inner.ascent + pad);

    let mut ops = Vec::with_capacity(inner.ops.len() + 1);
    let inner_a = inner.ascent;
    let inner_d = inner.descent;
    inner.place_into(&mut ops, pad + stroke * 0.5, 0.0);
    ops.push(DrawOp::Rect {
        x: stroke * 0.5,
        y: rect_y,
        width: rect_w,
        height: rect_h,
        stroke_width: stroke,
        color: ctx.color.clone(),
    });

    MathBox {
        width: rect_w + stroke,
        ascent: inner_a + pad + stroke * 0.5,
        descent: inner_d + pad + stroke * 0.5,
        ops,
    }
}

/// Sanitizes a LaTeX `\color` / `\textcolor` argument to a safe CSS hex or named color.
fn sanitize_color(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#')
        && (hex.len() == 3 || hex.len() == 6)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return trimmed.to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "black" | "white" | "red" | "green" | "blue" | "cyan" | "magenta" | "yellow" | "orange"
        | "purple" | "violet" | "gray" | "grey" | "darkgray" | "lightgray" | "brown" | "teal"
        | "navy" | "maroon" | "olive" | "lime" | "aqua" | "pink" | "gold" | "crimson"
        | "indigo" | "coral" | "salmon" | "steelblue" | "forestgreen" | "royalblue" | "darkred"
        | "darkblue" | "darkgreen" => lower,
        _ => fallback.to_owned(),
    }
}

/// Estimates the proportional advance width of `text` in points, slightly conservative (+4%)
/// so neighboring glyphs never collide across serif/math fallback fonts.
fn measure_str_advance(
    text: &str,
    font_size: f32,
    family: FontFamily,
    italic: bool,
    bold: bool,
) -> f32 {
    let mut sum_em = 0.0_f32;
    for ch in text.chars() {
        sum_em += char_advance_em(ch, family);
    }
    let mut mult = 1.04_f32;
    if bold {
        mult *= 1.06;
    }
    if italic {
        mult *= 1.02;
    }
    sum_em * font_size * mult
}

/// Proportional advance table (in `em`) calibrated to Times / Cambria / Noto Serif & Math metrics.
fn char_advance_em(ch: char, family: FontFamily) -> f32 {
    if family == FontFamily::Mono {
        return 0.60;
    }

    match ch {
        ' ' => 0.27,
        '\u{00a0}' => 0.27,
        'i' | 'l' | 'j' | '!' | '|' | '\'' | '′' | '.' | ',' | ':' | ';' => 0.31,
        'I' | 'J' => 0.38,
        't' | 'f' | 'r' | '(' | ')' | '[' | ']' | '/' | '\\' => 0.37,
        '·' | '∙' | '⋅' => 0.34,
        'a' | 'c' | 'e' | 's' | 'z' => 0.48,
        'b' | 'd' | 'g' | 'h' | 'k' | 'n' | 'o' | 'p' | 'q' | 'u' | 'v' | 'x' | 'y' => 0.52,
        '0'..='9' => 0.52,
        'm' => 0.80,
        'w' => 0.76,
        '{' | '}' => 0.48,
        'F' | 'L' | 'P' | 'S' | 'T' | 'E' | 'Z' => 0.64,
        'A' | 'B' | 'C' | 'D' | 'G' | 'H' | 'K' | 'N' | 'O' | 'Q' | 'R' | 'U' | 'V' | 'X' | 'Y' => {
            0.73
        }
        'M' => 0.90,
        'W' => 0.94,
        // Greek lowercase
        'ι' => 0.34,
        'α' | 'β' | 'γ' | 'δ' | 'ε' | 'ϵ' | 'ζ' | 'η' | 'θ' | 'ϑ' | 'κ' | 'λ' | 'μ' | 'ν' | 'ξ'
        | 'ο' | 'π' | 'ρ' | 'ϱ' | 'σ' | 'ς' | 'τ' | 'υ' | 'χ' => 0.56,
        'φ' | 'ϕ' | 'ψ' | 'ω' | 'ϖ' => 0.66,
        // Greek uppercase
        'Γ' | 'Δ' | 'Θ' | 'Λ' | 'Ξ' | 'Π' | 'Σ' | 'Υ' | 'Φ' | 'Ψ' | 'Ω' => 0.74,
        // Math operators and relations
        '-' | '−' => 0.54,
        '+' | '=' | '<' | '>' | '±' | '∓' | '×' | '÷' | '≤' | '≥' | '≠' | '≈' | '≡' | '∼' | '≃'
        | '≅' | '∈' | '∉' | '∋' | '⊂' | '⊃' | '⊆' | '⊇' | '∪' | '∩' | '∧' | '∨' | '⊥' | '∥'
        | '⊢' | '⊨' => 0.64,
        '⊕' | '⊗' | '⊙' | '∝' | '∞' | '∀' | '∃' | '∇' | '∅' => 0.76,
        '∂' => 0.56,
        'ℓ' => 0.42,
        'ℏ' => 0.54,
        '°' | '∘' => 0.44,
        '…' | '⋯' | '⋮' | '⋱' => 0.88,
        // Arrows
        '↑' | '↓' | '↕' | '⇑' | '⇓' => 0.52,
        '→' | '←' | '↔' | '⇒' | '⇐' | '⇔' | '↦' | '↗' | '↘' | '⇀' | '⇁' | '↼' | '↽' => {
            0.86
        }
        '⟶' | '⟵' | '⟷' | '⟹' | '⟸' | '⟺' | '⟼' => 1.24,
        // Big operators
        '∑' | '∏' | '∐' | '⋃' | '⋂' | '⨁' | '⨂' | '⋁' | '⋀' => 0.78,
        '∫' => 0.54,
        '∮' => 0.64,
        '∬' => 0.84,
        '∭' => 1.12,
        // Blackboard / special letters
        'ℝ' | 'ℂ' | 'ℕ' | 'ℤ' | 'ℚ' | 'ℙ' | 'ℍ' | 'ℜ' | 'ℑ' | '℘' | 'ℵ' => {
            0.74
        }
        // Unicode Mathematical Alphanumeric Symbols (Blackboard / Calligraphic / Fraktur)
        '\u{1d400}'..='\u{1d7ff}' => 0.76,
        // CJK wide characters
        '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}' => 0.96,
        _ => 0.58,
    }
}

/// Estimates tight vertical `(ascent, descent)` in points for a text/symbol run.
fn measure_str_vertical(text: &str, font_size: f32) -> (f32, f32) {
    let mut tall = false;
    let mut desc = false;
    for ch in text.chars() {
        if matches!(
            ch,
            'A'..='Z'
                | '0'..='9'
                | 'b'
                | 'd'
                | 'f'
                | 'h'
                | 'k'
                | 'l'
                | 't'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '/'
                | '\\'
                | '!'
                | '?'
                | '′'
                | 'β'
                | 'δ'
                | 'ζ'
                | 'θ'
                | 'ϑ'
                | 'λ'
                | 'ξ'
                | 'φ'
                | 'ϕ'
                | 'ψ'
                | 'Γ'
                | 'Δ'
                | 'Θ'
                | 'Λ'
                | 'Ξ'
                | 'Π'
                | 'Σ'
                | 'Υ'
                | 'Φ'
                | 'Ψ'
                | 'Ω'
                | '∂'
                | '∇'
                | '∀'
                | '∃'
                | '∅'
                | 'ℝ'
                | 'ℂ'
                | 'ℕ'
                | 'ℤ'
                | 'ℚ'
                | 'ℙ'
                | 'ℍ'
                | 'ℓ'
                | 'ℏ'
                | '\u{1d400}'..='\u{1d7ff}'
        ) {
            tall = true;
        }
        if matches!(
            ch,
            'g' | 'j'
                | 'p'
                | 'q'
                | 'y'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '/'
                | '\\'
                | ','
                | ';'
                | 'β'
                | 'γ'
                | 'ζ'
                | 'η'
                | 'μ'
                | 'ξ'
                | 'ρ'
                | 'ϱ'
                | 'ς'
                | 'φ'
                | 'ϕ'
                | 'χ'
                | 'ψ'
        ) {
            desc = true;
        }
    }
    let ascent = if tall {
        0.76 * font_size
    } else {
        0.56 * font_size
    };
    let descent = if desc {
        0.24 * font_size
    } else {
        0.05 * font_size
    };
    (ascent, descent)
}

/// Computes padded, strictly positive, finite `(width, height, ascent, descent)` SVG metrics.
fn finalize_svg_metrics(mbox: &MathBox, base_pt: f32) -> (f32, f32, f32, f32) {
    let raw_w = if mbox.width.is_finite() {
        mbox.width.max(0.0)
    } else {
        0.0
    };
    let raw_a = if mbox.ascent.is_finite() {
        mbox.ascent.max(0.0)
    } else {
        0.0
    };
    let raw_d = if mbox.descent.is_finite() {
        mbox.descent.max(0.0)
    } else {
        0.0
    };

    let w = (raw_w + 2.0 * SVG_HORIZONTAL_PAD_PT).max(base_pt * 0.25);
    let a = (raw_a + SVG_VERTICAL_PAD_PT).max(base_pt * 0.55);
    let d = (raw_d + SVG_VERTICAL_PAD_PT).max(SVG_VERTICAL_PAD_PT);
    let h = a + d;
    (w, h, a, d)
}

/// Sanitizes an optional user-chosen math system font family into a safe SVG `font-family`
/// attribute value with a `serif` fallback (returns `None` when empty or unset).
fn sanitize_math_font_attr(math_font_family: Option<&str>) -> Option<String> {
    let cleaned: String = math_font_family?
        .trim()
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, '"' | '\'' | '<' | '>' | '&' | ';' | ','))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("{trimmed}, serif"))
    }
}

/// Serializes a laid-out [`MathBox`] as an inline baseline-aligned `<svg>` tag.
fn emit_inline_svg(mbox: &MathBox, base_pt: f32, math_font_family: Option<&str>) -> String {
    let (w, h, ascent, depth) = finalize_svg_metrics(mbox, base_pt);
    let custom_serif = sanitize_math_font_attr(math_font_family);
    let mut out = String::with_capacity(256 + mbox.ops.len() * 96);
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.2}pt\" height=\"{h:.2}pt\" viewBox=\"0 0 {w:.2} {h:.2}\" style=\"display:inline;width:{w:.2}pt;height:{h:.2}pt;vertical-align:-{depth:.2}pt;\">"
    );
    emit_ops(
        &mut out,
        &mbox.ops,
        SVG_HORIZONTAL_PAD_PT,
        ascent,
        custom_serif.as_deref(),
    );
    out.push_str("</svg>");
    out
}

/// Serializes a laid-out [`MathBox`] as a centered display `<div class="math-block"><svg>...</svg></div>`.
fn emit_display_svg(
    mbox: &MathBox,
    base_pt: f32,
    max_width_pt: f32,
    math_font_family: Option<&str>,
) -> String {
    let (w, h, ascent, _depth) = finalize_svg_metrics(mbox, base_pt);
    let custom_serif = sanitize_math_font_attr(math_font_family);
    let limit = if max_width_pt.is_finite() && max_width_pt > 20.0 {
        max_width_pt
    } else {
        475.0
    };
    let (disp_w, disp_h) = if w > limit {
        let scale = limit / w;
        (limit, (h * scale).max(1.0))
    } else {
        (w, h)
    };

    let mut out = String::with_capacity(280 + mbox.ops.len() * 96);
    let _ = write!(
        out,
        "<div class=\"math-block\"><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{disp_w:.2}pt\" height=\"{disp_h:.2}pt\" viewBox=\"0 0 {w:.2} {h:.2}\" style=\"display:inline;width:{disp_w:.2}pt;height:{disp_h:.2}pt;\">"
    );
    emit_ops(
        &mut out,
        &mbox.ops,
        SVG_HORIZONTAL_PAD_PT,
        ascent,
        custom_serif.as_deref(),
    );
    out.push_str("</svg></div>");
    out
}

/// Appends XML-safe SVG primitives for `ops`, shifting coordinates by `(origin_x, origin_y)`.
fn emit_ops(
    out: &mut String,
    ops: &[DrawOp],
    origin_x: f32,
    origin_y: f32,
    custom_serif: Option<&str>,
) {
    for op in ops {
        match op {
            DrawOp::Text {
                x,
                y,
                text,
                font_size,
                family,
                italic,
                bold,
                color,
            } => {
                let px = finite_or(*x + origin_x, 0.0);
                let py = finite_or(*y + origin_y, 0.0);
                let sz = finite_or(*font_size, 12.0).max(1.0);
                let family_attr = match family {
                    FontFamily::Serif => custom_serif.unwrap_or(family.as_svg_attr()),
                    FontFamily::Sans | FontFamily::Mono => family.as_svg_attr(),
                };
                let _ = write!(
                    out,
                    "<text x=\"{px:.2}\" y=\"{py:.2}\" fill=\"{color}\" font-family=\"{family_attr}\" font-size=\"{sz:.2}\""
                );
                if *italic {
                    out.push_str(" font-style=\"italic\"");
                }
                if *bold {
                    out.push_str(" font-weight=\"bold\"");
                }
                out.push('>');
                push_xml_escaped(out, text);
                out.push_str("</text>");
            }
            DrawOp::Line {
                x1,
                y1,
                x2,
                y2,
                stroke_width,
                color,
            } => {
                let ax = finite_or(*x1 + origin_x, 0.0);
                let ay = finite_or(*y1 + origin_y, 0.0);
                let bx = finite_or(*x2 + origin_x, 0.0);
                let by = finite_or(*y2 + origin_y, 0.0);
                let sw = finite_or(*stroke_width, 0.6).max(0.25);
                let _ = write!(
                    out,
                    "<line x1=\"{ax:.2}\" y1=\"{ay:.2}\" x2=\"{bx:.2}\" y2=\"{by:.2}\" stroke=\"{color}\" stroke-width=\"{sw:.2}\" stroke-linecap=\"round\"/>"
                );
            }
            DrawOp::Path {
                cmds,
                stroke_width,
                color,
            } => {
                if cmds.is_empty() {
                    continue;
                }
                let sw = finite_or(*stroke_width, 0.6).max(0.25);
                out.push_str("<path d=\"");
                for (i, cmd) in cmds.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    match cmd {
                        PathCmd::MoveTo(x, y) => {
                            let _ = write!(
                                out,
                                "M{:.2} {:.2}",
                                finite_or(*x + origin_x, 0.0),
                                finite_or(*y + origin_y, 0.0)
                            );
                        }
                        PathCmd::LineTo(x, y) => {
                            let _ = write!(
                                out,
                                "L{:.2} {:.2}",
                                finite_or(*x + origin_x, 0.0),
                                finite_or(*y + origin_y, 0.0)
                            );
                        }
                        PathCmd::QuadTo(x1, y1, x, y) => {
                            let _ = write!(
                                out,
                                "Q{:.2} {:.2} {:.2} {:.2}",
                                finite_or(*x1 + origin_x, 0.0),
                                finite_or(*y1 + origin_y, 0.0),
                                finite_or(*x + origin_x, 0.0),
                                finite_or(*y + origin_y, 0.0)
                            );
                        }
                        PathCmd::CubicTo(x1, y1, x2, y2, x, y) => {
                            let _ = write!(
                                out,
                                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                                finite_or(*x1 + origin_x, 0.0),
                                finite_or(*y1 + origin_y, 0.0),
                                finite_or(*x2 + origin_x, 0.0),
                                finite_or(*y2 + origin_y, 0.0),
                                finite_or(*x + origin_x, 0.0),
                                finite_or(*y + origin_y, 0.0)
                            );
                        }
                    }
                }
                let _ = write!(
                    out,
                    "\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{sw:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
                );
            }
            DrawOp::Rect {
                x,
                y,
                width,
                height,
                stroke_width,
                color,
            } => {
                let rx = finite_or(*x + origin_x, 0.0);
                let ry = finite_or(*y + origin_y, 0.0);
                let rw = finite_or(*width, 1.0).max(0.5);
                let rh = finite_or(*height, 1.0).max(0.5);
                let sw = finite_or(*stroke_width, 0.6).max(0.25);
                let _ = write!(
                    out,
                    "<rect x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{sw:.2}\"/>"
                );
            }
            DrawOp::Circle { cx, cy, r, color } => {
                let px = finite_or(*cx + origin_x, 0.0);
                let py = finite_or(*cy + origin_y, 0.0);
                let rad = finite_or(*r, 0.7).max(0.25);
                let _ = write!(
                    out,
                    "<circle cx=\"{px:.2}\" cy=\"{py:.2}\" r=\"{rad:.2}\" fill=\"{color}\"/>"
                );
            }
        }
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}
