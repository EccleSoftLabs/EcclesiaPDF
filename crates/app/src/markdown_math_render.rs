//! Reactive KaTeX / RaTeX math renderer for Markdown preview (`TextView`).
//!
//! `nsh_base::TextView`'s built-in formula renderer hardcodes `BODY_SIZE = 15.0 px` (`11.25 pt`)
//! regardless of the surrounding `TextViewPart::Root` font size. This module implements a
//! custom `.render_math(...)` callback that reuses `nsh_base::MATH_FONTS` (zero duplicated font
//! bytes) with RaTeX layout and `skrifa` vector glyph outlines drawn onto an NSH `canvas`,
//! scaling reactively to the user's configured Math (or Markdown body) font size without
//! remounting the document or losing scroll position.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use nsh_base::TextViewMath;
use nsh_core::element::Painter;
use nsh_core::prelude::*;
use nsh_core::{LineHeight, SvgPaint};
use ratex_font::FontId;
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_types::{Color as TexColor, DisplayItem, DisplayList, MathStyle, PathCommand};
use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, GlyphId, MetadataProvider as _, OutlineGlyphCollection};

/// A formula laid out by RaTeX in em units.
#[derive(Debug, Clone)]
struct Formula {
    list: DisplayList,
}

/// Computed canvas box dimensions (in logical pixels) for a typeset formula.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MathBoxMetrics {
    width: f32,
    height: f32,
    top: f32,
}

/// Maximum number of `(tex, display)` entries retained in [`CACHE`], including negative (`None`)
/// entries for rejected TeX fragments.
const CACHE_SIZE: usize = 512;

/// Maximum TeX source length eligible for caching so oversized inputs cannot pin cache memory.
const MAX_CACHED_TEX_LEN: usize = 4096;

/// How far the math axis sits above the baseline in ems (KaTeX's `axis_height` = `0.25`).
const AXIS: f64 = 0.25;

/// Extra vertical padding in ems so round glyphs (`0`, `6`) and extreme ascenders never clip
/// against the canvas bounds.
const OVERSHOOT: f64 = 0.05;

/// Fallback size in logical pixels when a caller supplies a non-finite or non-positive font size.
const FALLBACK_MATH_PX: f32 = 16.0;

static CACHE: Mutex<FormulaCache> = Mutex::new(FormulaCache::new());

struct CachedFormula {
    used: u64,
    formula: Option<Arc<Formula>>,
}

struct FormulaCache {
    /// Separate buckets for inline (`0`) and display (`1`) math formulas.
    entries: [Option<HashMap<Box<str>, CachedFormula>>; 2],
    tick: u64,
}

impl FormulaCache {
    const fn new() -> Self {
        Self {
            entries: [None, None],
            tick: 0,
        }
    }

    fn len(&self) -> usize {
        self.entries
            .iter()
            .filter_map(Option::as_ref)
            .map(HashMap::len)
            .sum()
    }

    fn get(&mut self, tex: &str, display: bool) -> Option<Option<Arc<Formula>>> {
        let entry = self.entries[usize::from(display)].as_mut()?.get_mut(tex)?;
        self.tick = self.tick.wrapping_add(1);
        entry.used = self.tick;
        Some(entry.formula.clone())
    }

    fn insert(&mut self, tex: &str, display: bool, formula: Option<Arc<Formula>>) {
        self.tick = self.tick.wrapping_add(1);
        let used = self.tick;
        let bucket = usize::from(display);
        if let Some(entry) = self.entries[bucket].as_mut().and_then(|m| m.get_mut(tex)) {
            entry.used = used;
            entry.formula = formula;
            return;
        }
        if self.len() >= CACHE_SIZE {
            self.evict_lru();
        }
        self.entries[bucket]
            .get_or_insert_with(HashMap::new)
            .insert(Box::from(tex), CachedFormula { used, formula });
    }

    fn evict_lru(&mut self) {
        let victim = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(bucket, map)| {
                map.as_ref()?
                    .iter()
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(key, entry)| (bucket, key, entry.used))
            })
            .min_by_key(|(_, _, used)| *used)
            .map(|(bucket, key, _)| (bucket, key.clone()));
        if let Some((bucket, key)) = victim
            && let Some(map) = self.entries[bucket].as_mut()
        {
            map.remove(&key);
        }
    }
}

fn lock_cache() -> MutexGuard<'static, FormulaCache> {
    CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Parses and lays out `tex` without touching [`CACHE`].
fn typeset_uncached(tex: &str, display: bool) -> Option<Formula> {
    let nodes = ratex_parser::parse(tex).ok()?;
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: TexColor::BLACK,
        ..LayoutOptions::default()
    };
    let root = layout(&nodes, &options);
    validate_layout(&root).ok()?;
    let list = to_display_list(&root);
    (list.width.is_finite() && list.height.is_finite() && list.depth.is_finite())
        .then_some(Formula { list })
}

/// Parses and lays out `tex`, caching both valid display lists and rejected TeX inputs by
/// `(tex, display)`.
fn typeset(tex: &str, display: bool) -> Option<Arc<Formula>> {
    if tex.len() > MAX_CACHED_TEX_LEN {
        return typeset_uncached(tex, display).map(Arc::new);
    }
    if let Some(cached) = lock_cache().get(tex, display) {
        return cached;
    }
    let formula = typeset_uncached(tex, display).map(Arc::new);
    lock_cache().insert(tex, display, formula.clone());
    formula
}

/// The KaTeX fonts in the exact order packed inside `nsh_base::MATH_FONTS`.
const FONTS: [(FontId, &str); 19] = [
    (FontId::AmsRegular, "AMS-Regular"),
    (FontId::CaligraphicRegular, "Caligraphic-Regular"),
    (FontId::FrakturRegular, "Fraktur-Regular"),
    (FontId::FrakturBold, "Fraktur-Bold"),
    (FontId::MainBold, "Main-Bold"),
    (FontId::MainBoldItalic, "Main-BoldItalic"),
    (FontId::MainItalic, "Main-Italic"),
    (FontId::MainRegular, "Main-Regular"),
    (FontId::MathBoldItalic, "Math-BoldItalic"),
    (FontId::MathItalic, "Math-Italic"),
    (FontId::SansSerifBold, "SansSerif-Bold"),
    (FontId::SansSerifItalic, "SansSerif-Italic"),
    (FontId::SansSerifRegular, "SansSerif-Regular"),
    (FontId::ScriptRegular, "Script-Regular"),
    (FontId::Size1Regular, "Size1-Regular"),
    (FontId::Size2Regular, "Size2-Regular"),
    (FontId::Size3Regular, "Size3-Regular"),
    (FontId::Size4Regular, "Size4-Regular"),
    (FontId::TypewriterRegular, "Typewriter-Regular"),
];

/// Unpacks `nsh_base::MATH_FONTS` once per process and looks up a KaTeX font face by RaTeX name.
fn face(font: &str) -> Option<&'static Face> {
    static FACES: OnceLock<HashMap<FontId, Face>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        let Ok(pack) = zstd::decode_all(nsh_base::MATH_FONTS) else {
            log::error!("failed to unpack embedded KaTeX font pack");
            return HashMap::new();
        };
        // Faces borrow their unpacked bytes for the lifetime of the process.
        let mut rest: &'static [u8] = Vec::leak(pack);
        let mut faces = HashMap::with_capacity(FONTS.len());
        for (id, _) in FONTS {
            let Some((len, tail)) = rest.split_first_chunk::<4>() else {
                break;
            };
            let len = u32::from_le_bytes(*len) as usize;
            let Some((bytes, tail)) = (len <= tail.len()).then(|| tail.split_at(len)) else {
                break;
            };
            rest = tail;
            if let Some(face) = Face::parse(bytes) {
                faces.insert(id, face);
            }
        }
        faces
    });
    faces.get(&FontId::parse(font)?)
}

/// A parsed KaTeX font face providing glyph outline lookup.
struct Face {
    charmap: Charmap<'static>,
    outlines: OutlineGlyphCollection<'static>,
    units_per_em: u16,
}

impl Face {
    fn parse(bytes: &'static [u8]) -> Option<Self> {
        let font = FontRef::new(bytes).ok()?;
        Some(Self {
            charmap: font.charmap(),
            outlines: font.outline_glyphs(),
            units_per_em: font.head().ok()?.units_per_em(),
        })
    }

    fn glyph_index(&self, ch: char) -> Option<GlyphId> {
        self.charmap.map(ch)
    }

    fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    fn outline_glyph(&self, glyph: GlyphId, pen: &mut impl OutlinePen) {
        if let Some(outline) = self.outlines.get(glyph) {
            let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
            if let Err(err) = outline.draw(settings, pen) {
                log::debug!("KaTeX glyph outline failed to draw: {err}");
            }
        }
    }
}

/// Applies the current view foreground color for default black items, or an explicit TeX `\color`.
fn paint(p: Painter, color: &TexColor) -> Painter {
    if *color == TexColor::BLACK {
        p.fill_style_from_view(SvgPaint::CurrentColor)
    } else {
        p.fill_style(Hsla::from(Rgba {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a,
        }))
    }
}

/// Records a glyph's vector outline into a [`Painter`] from font units (y-up) to logical pixels
/// (y-down).
struct Outline {
    p: Option<Painter>,
    x: f32,
    y: f32,
    scale: f32,
}

impl Outline {
    fn at(&self, x: f32, y: f32) -> Point<Points> {
        point(px(self.x + x * self.scale), px(self.y - y * self.scale))
    }

    fn with(&mut self, f: impl FnOnce(Painter) -> Painter) {
        let p = self
            .p
            .take()
            .expect("canvas painter is present during outline draw");
        self.p = Some(f(p));
    }
}

impl OutlinePen for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let to = self.at(x, y);
        self.with(|p| p.move_to(to.x.0, to.y.0));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let to = self.at(x, y);
        self.with(|p| p.line_to(to.x.0, to.y.0));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, to) = (self.at(x1, y1), self.at(x, y));
        self.with(|p| p.quadratic_curve_to(c, to));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c1, c2, to) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        self.with(|p| p.bezier_curve_to(c1, c2, to));
    }

    fn close(&mut self) {
        self.with(Painter::close_path);
    }
}

/// Computes the padded canvas width, height, and vertical formula offset in logical pixels for
/// `list` drawn at `size_px` pixels per em.
fn formula_box_metrics(list: &DisplayList, size_px: f32, display: bool) -> MathBoxMetrics {
    let size = if size_px.is_finite() && size_px > 0.0 {
        size_px
    } else {
        FALLBACK_MATH_PX
    };
    let (above, below) = if display {
        (list.height + OVERSHOOT, list.depth + OVERSHOOT)
    } else {
        let half = (list.height - AXIS).max(list.depth + AXIS) + OVERSHOOT;
        (half + AXIS, half - AXIS)
    };
    MathBoxMetrics {
        width: list.width as f32 * size,
        height: (above + below) as f32 * size,
        top: ((above - list.height) as f32) * size,
    }
}

/// Draws `list` at `size` logical pixels per em with its top offset `top` pixels below the canvas
/// top edge.
fn draw(list: &DisplayList, size: f32, top: f32) -> Painter {
    let mut p = Painter::new();
    let pt = |v: f64| v as f32 * size;
    for item in &list.items {
        p = match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                color,
            } => {
                let Some(face) = face(font) else {
                    continue;
                };
                let id = FontId::parse(font).unwrap_or(FontId::MainRegular);
                let ch = ratex_font::katex_ttf_glyph_char(id, *char_code);
                let Some(glyph) = face.glyph_index(ch) else {
                    continue;
                };
                let units = f32::from(face.units_per_em());
                let mut outline = Outline {
                    p: Some(paint(p, color).begin_path()),
                    x: pt(*x),
                    y: top + pt(*y),
                    scale: size * *scale as f32 / units,
                };
                face.outline_glyph(glyph, &mut outline);
                outline
                    .p
                    .take()
                    .expect("canvas painter is present after outline draw")
                    .fill()
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                color,
                ..
            } => {
                let t = pt(*thickness).max(1.0);
                paint(p, color).fill_rect(pt(*x), top + pt(*y) - t / 2.0, pt(*width), t)
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                color,
            } => paint(p, color).fill_rect(pt(*x), top + pt(*y), pt(*width), pt(*height)),
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let (ox, oy) = (pt(*x), top + pt(*y));
                let at = |x: f64, y: f64| point(px(ox + pt(x)), px(oy + pt(y)));
                let mut q = paint(p, color).begin_path();
                for cmd in commands {
                    q = match *cmd {
                        PathCommand::MoveTo { x, y } => {
                            let to = at(x, y);
                            q.move_to(to.x.0, to.y.0)
                        }
                        PathCommand::LineTo { x, y } => {
                            let to = at(x, y);
                            q.line_to(to.x.0, to.y.0)
                        }
                        PathCommand::QuadTo { x1, y1, x, y } => {
                            q.quadratic_curve_to(at(x1, y1), at(x, y))
                        }
                        PathCommand::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => q.bezier_curve_to(at(x1, y1), at(x2, y2), at(x, y)),
                        PathCommand::Close => q.close_path(),
                    };
                }
                if *fill {
                    q.fill()
                } else {
                    q.stroke_style_from_view(SvgPaint::CurrentColor)
                        .line_width((size * 0.04).max(1.0))
                        .stroke()
                }
            }
        };
    }
    p
}

/// Renders a pre-typeset [`Formula`] onto an NSH `canvas` sized to `size_px` logical pixels per em.
fn render_formula_canvas(formula: &Formula, size_px: f32, display: bool) -> AnyElement {
    let size = if size_px.is_finite() && size_px > 0.0 {
        size_px
    } else {
        FALLBACK_MATH_PX
    };
    let metrics = formula_box_metrics(&formula.list, size, display);
    let painter = draw(&formula.list, size, metrics.top);
    canvas(painter)
        .w(px(metrics.width))
        .h(px(metrics.height))
        .flex_none()
        .into_element()
}

/// Reactive typography and palette closures supplied by the Markdown reader to
/// [`render_markdown_math`].
#[derive(Clone, Copy)]
pub(crate) struct MarkdownMathContext<FM, FC, FF, FI, FB, FBr> {
    /// Reactive math font size in logical pixels (`math_pt * (96 / 72) / ui_scale`).
    pub(crate) math_font_px: FM,
    /// Reactive monospace font size used when malformed TeX falls back to literal source code.
    pub(crate) mono_font_size: FC,
    /// Reactive monospace font family used when malformed TeX falls back to literal source code.
    pub(crate) mono_font_family: FF,
    /// Reactive foreground ink color for glyphs, rules, and fallback text.
    pub(crate) ink_fg: FI,
    /// Reactive muted surface background for fallback math containers.
    pub(crate) surface_muted_bg: FB,
    /// Reactive border color for fallback display-math boxes.
    pub(crate) border_col: FBr,
}

/// Renders malformed or unsupported TeX cleanly as monospace source text.
fn render_fallback_math<FM, FC, FF, FI, FB, FBr>(
    tex: SharedString,
    display: bool,
    ctx: MarkdownMathContext<FM, FC, FF, FI, FB, FBr>,
) -> AnyElement
where
    FM: Fn() -> f32 + Copy + 'static,
    FC: Fn() -> Points + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
    FI: Fn() -> AdaptiveColor + Copy + 'static,
    FB: Fn() -> AdaptiveColor + Copy + 'static,
    FBr: Fn() -> AdaptiveColor + Copy + 'static,
{
    if display {
        view()
            .py(px(14.0))
            .px(px(16.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(ctx.border_col)
            .bg(ctx.surface_muted_bg)
            .child(
                text(tex)
                    .font_family(ctx.mono_font_family)
                    .text_size(ctx.mono_font_size)
                    .line_height(LineHeight::Multiple(1.6))
                    .text_color(ctx.ink_fg)
                    .select_text(),
            )
            .into_element()
    } else {
        text(tex)
            .font_family(ctx.mono_font_family)
            .text_size(ctx.mono_font_size)
            .text_color(ctx.ink_fg)
            .bg(ctx.surface_muted_bg)
            .rounded(px(4.0))
            .into_element()
    }
}

/// Renders an inline or display [`TextViewMath`] formula at the reader's live reactive
/// `math_font_px()`, resizing formulas instantaneously when Math or Markdown font size changes
/// without remounting the surrounding document or resetting scroll position.
pub(crate) fn render_markdown_math<FM, FC, FF, FI, FB, FBr>(
    math: &TextViewMath,
    ctx: MarkdownMathContext<FM, FC, FF, FI, FB, FBr>,
) -> AnyElement
where
    FM: Fn() -> f32 + Copy + 'static,
    FC: Fn() -> Points + Copy + 'static,
    FF: Fn() -> SharedString + Copy + 'static,
    FI: Fn() -> AdaptiveColor + Copy + 'static,
    FB: Fn() -> AdaptiveColor + Copy + 'static,
    FBr: Fn() -> AdaptiveColor + Copy + 'static,
{
    let tex = math.tex.clone();
    let display = math.display;
    let Some(formula) = typeset(tex.as_ref(), display) else {
        return render_fallback_math(tex, display, ctx);
    };

    if display {
        let copy_src = SharedString::from(format!("$${tex}$$"));
        let label_src = tex.clone();
        let formula_for_dyn = Arc::clone(&formula);
        scroll()
            .horizontal()
            .scrollbar(false)
            .child(
                view()
                    .flex_row()
                    .justify_center()
                    .min_w(relative(1.0))
                    .py(move || px(((ctx.math_font_px)() * 0.25).max(2.0)))
                    .child(
                        text("").select_text().child(
                            view()
                                .flex_row()
                                .align_middle()
                                .text_color(ctx.ink_fg)
                                .label(label_src)
                                .copy_text(copy_src)
                                .child(dynamic(move || {
                                    let sz = (ctx.math_font_px)();
                                    render_formula_canvas(&formula_for_dyn, sz, true)
                                })),
                        ),
                    ),
            )
            .into_element()
    } else {
        let copy_src = SharedString::from(format!("${tex}$"));
        let label_src = tex.clone();
        let formula_for_dyn = Arc::clone(&formula);
        view()
            .flex_row()
            .align_middle()
            .text_color(ctx.ink_fg)
            .label(label_src)
            .copy_text(copy_src)
            .child(dynamic(move || {
                let sz = (ctx.math_font_px)();
                render_formula_canvas(&formula_for_dyn, sz, false)
            }))
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure_formula_box(tex: &str, display: bool, size_px: f32) -> Option<MathBoxMetrics> {
        let formula = typeset(tex, display)?;
        Some(formula_box_metrics(&formula.list, size_px, display))
    }

    #[test]
    fn katex_font_pack_unpacks_all_faces() {
        for (_, name) in FONTS {
            assert!(
                face(name).is_some(),
                "KaTeX font face {name} failed to unpack from nsh_base::MATH_FONTS"
            );
        }
    }

    #[test]
    fn common_inline_and_display_formulas_typeset_and_fail_safely_on_invalid_tex() {
        let samples = [
            "E = mc^2",
            r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
            r"\int_0^\infty e^{-x^2} \, dx = \frac{\sqrt{\pi}}{2}",
            r"\lim_{n \to \infty} \left(1 + \frac{1}{n}\right)^n = e",
            r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}",
            r"\mathbb{R}^n \to \mathcal{L}",
        ];
        for tex in samples {
            for display in [false, true] {
                let formula = typeset(tex, display)
                    .unwrap_or_else(|| panic!("expected formula to typeset: {tex}"));
                assert!(formula.list.width > 0.0, "{tex} (display={display})");
                assert!(!formula.list.items.is_empty(), "{tex} (display={display})");
            }
        }
        assert!(typeset(r"\frac{a}", false).is_none());
        assert!(typeset("{a", true).is_none());
    }

    #[test]
    fn rendered_math_box_scales_linearly_with_math_font_px() {
        let expected_ratio = 20.0_f32 / 15.0_f32;
        for (tex, display) in [
            ("E = mc^2", false),
            (
                r"\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}",
                false,
            ),
            (r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}", true),
            (r"\int_0^\infty e^{-x^2} \, dx = \frac{\sqrt{\pi}}{2}", true),
        ] {
            let box_15 = measure_formula_box(tex, display, 15.0).expect("typeset at 15px");
            let box_20 = measure_formula_box(tex, display, 20.0).expect("typeset at 20px");
            assert!(box_15.width > 0.0 && box_15.height > 0.0);
            let width_ratio = box_20.width / box_15.width;
            let height_ratio = box_20.height / box_15.height;
            assert!(
                (width_ratio - expected_ratio).abs() < 1e-5,
                "{tex} (display={display}): width ratio {width_ratio} != {expected_ratio}"
            );
            assert!(
                (height_ratio - expected_ratio).abs() < 1e-5,
                "{tex} (display={display}): height ratio {height_ratio} != {expected_ratio}"
            );
        }
    }

    #[test]
    fn formula_cache_reuses_entries_evicts_lru_and_skips_oversized_tex() {
        let mut cache = FormulaCache::new();
        let dummy = Arc::new(typeset_uncached("x", false).expect("typeset x"));
        cache.insert("k0", false, Some(Arc::clone(&dummy)));
        cache.insert("bad0", true, None);
        for i in 1..(CACHE_SIZE - 1) {
            cache.insert(&format!("k{i}"), i % 2 == 1, Some(Arc::clone(&dummy)));
        }
        assert_eq!(cache.len(), CACHE_SIZE);
        assert!(cache.get("k0", false).expect("k0 hit").is_some());
        assert!(cache.get("bad0", true).expect("bad0 hit").is_none());

        cache.insert("overflow", false, Some(dummy));
        assert_eq!(cache.len(), CACHE_SIZE);
        assert!(cache.get("k0", false).is_some());
        assert!(cache.get("bad0", true).is_some());
        assert!(cache.get("k1", true).is_none());
        assert!(cache.get("overflow", false).is_some());

        let huge = "{".repeat(MAX_CACHED_TEX_LEN + 1);
        let len_before = lock_cache().len();
        assert!(typeset(&huge, false).is_none());
        assert_eq!(lock_cache().len(), len_before);
    }
}
