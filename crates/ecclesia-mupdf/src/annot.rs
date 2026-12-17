//! PDF annotations.

use core::ffi::c_int;
use core::marker::PhantomData;
use core::ptr::{self, NonNull};
use std::ffi::CString;

use ecclesia_mupdf_sys::{
    self as sys, PDF_ANNOT_UNKNOWN, ex_annot_arrays, ex_annot_contents, ex_annot_info,
    ex_annot_ink_widths, ex_annot_props, ex_annot_props_of, ex_annot_text, ex_drop_annot,
    ex_first_annot, ex_next_annot, fz_point, fz_quad, fz_rect, pdf_annot,
};

use crate::buffer;
use crate::context::{check, drop_with_context, with_context};
use crate::error::{MuError, Result};
use crate::geometry::{PagePoint, PageRect, Quad};
use crate::page::Page;

/// The shim's annotation texts (`EX_ANNOT_*` in `shim.h`).
const ID: c_int = 1;
const AUTHOR: c_int = 2;
const APP_DATA: c_int = 3;
const GROUP: c_int = 4;
const ICON: c_int = 5;
const FONT: c_int = 6;
const REPLY_TO: c_int = 7;
const STATE: c_int = 8;
const LAYER: c_int = 9;

/// How a text box is drawn (PDF's `/IT` on a free-text annotation, A.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Intent {
    /// A box of text: the default.
    #[default]
    Plain,
    /// A box with a leader line to what it is about (A.7).
    Callout,
    /// Text typed onto the page, as on a form that has no fields.
    Typewriter,
}

impl Intent {
    /// MuPDF's `enum pdf_intent` value.
    fn raw(self) -> c_int {
        match self {
            Self::Plain => 0,
            Self::Callout => 1,
            Self::Typewriter => 2,
        }
    }

    /// The intent MuPDF names `raw`; any that isn't a text box's reads as plain.
    fn from_raw(raw: c_int) -> Self {
        match raw {
            1 => Self::Callout,
            2 => Self::Typewriter,
            _ => Self::Plain,
        }
    }
}

/// How a line, polyline or polygon ends, or a callout's leader line at its tip (PDF's `/LE`, A.7, A.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineEnd {
    /// None: the default.
    #[default]
    None,
    /// A square.
    Square,
    /// A circle.
    Circle,
    /// A diamond.
    Diamond,
    /// An open arrowhead.
    OpenArrow,
    /// A closed, filled arrowhead.
    ClosedArrow,
    /// A short line across the end.
    Butt,
    /// An open arrowhead pointing back.
    ROpenArrow,
    /// A closed arrowhead pointing back.
    RClosedArrow,
    /// A slash across the end.
    Slash,
}

impl LineEnd {
    /// Every ending, in MuPDF's order (`enum pdf_line_ending`).
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::Square,
        Self::Circle,
        Self::Diamond,
        Self::OpenArrow,
        Self::ClosedArrow,
        Self::Butt,
        Self::ROpenArrow,
        Self::RClosedArrow,
        Self::Slash,
    ];

    fn raw(self) -> c_int {
        Self::ALL
            .iter()
            .position(|&end| end == self)
            .and_then(|index| c_int::try_from(index).ok())
            .unwrap_or(0)
    }

    fn from_raw(raw: c_int) -> Self {
        usize::try_from(raw)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .unwrap_or_default()
    }
}

/// How a text box's lines are aligned (PDF's `/Q`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Align {
    /// Left: the default.
    #[default]
    Left,
    /// Centred.
    Center,
    /// Right.
    Right,
}

impl Align {
    fn raw(self) -> c_int {
        match self {
            Self::Left => 0,
            Self::Center => 1,
            Self::Right => 2,
        }
    }

    fn from_raw(raw: c_int) -> Self {
        match raw {
            1 => Self::Center,
            2 => Self::Right,
            _ => Self::Left,
        }
    }
}

/// The subtype of a PDF annotation (PDF 2.0, table 171).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AnnotKind {
    /// A note icon (sticky note).
    Text,
    /// A link.
    Link,
    /// Text drawn on the page.
    FreeText,
    /// A straight line.
    Line,
    /// A rectangle.
    Square,
    /// An ellipse.
    Circle,
    /// A closed polygon.
    Polygon,
    /// An open polyline.
    PolyLine,
    /// Text highlight.
    Highlight,
    /// Text underline.
    Underline,
    /// Squiggly underline.
    Squiggly,
    /// Strikeout.
    StrikeOut,
    /// Area marked for redaction.
    Redact,
    /// A rubber stamp.
    Stamp,
    /// An insertion caret.
    Caret,
    /// Freehand ink.
    Ink,
    /// The pop-up window of another annotation.
    Popup,
    /// An attached file.
    FileAttachment,
    /// A sound.
    Sound,
    /// A movie (deprecated in PDF 2.0).
    Movie,
    /// Rich media (video, 3D).
    RichMedia,
    /// A form field.
    Widget,
    /// A screen region for media.
    Screen,
    /// A printer's mark.
    PrinterMark,
    /// A trap network.
    TrapNet,
    /// A watermark.
    Watermark,
    /// 3D artwork.
    ThreeD,
    /// A projection (PDF 2.0).
    Projection,
    /// A subtype MuPDF doesn't know.
    Unknown,
}

impl AnnotKind {
    /// MuPDF's `enum pdf_annot_type` for it; `None` for [`AnnotKind::Unknown`].
    pub(crate) fn raw(self) -> Option<c_int> {
        Some(match self {
            Self::Text => sys::PDF_ANNOT_TEXT,
            Self::Link => sys::PDF_ANNOT_LINK,
            Self::FreeText => sys::PDF_ANNOT_FREE_TEXT,
            Self::Line => sys::PDF_ANNOT_LINE,
            Self::Square => sys::PDF_ANNOT_SQUARE,
            Self::Circle => sys::PDF_ANNOT_CIRCLE,
            Self::Polygon => sys::PDF_ANNOT_POLYGON,
            Self::PolyLine => sys::PDF_ANNOT_POLY_LINE,
            Self::Highlight => sys::PDF_ANNOT_HIGHLIGHT,
            Self::Underline => sys::PDF_ANNOT_UNDERLINE,
            Self::Squiggly => sys::PDF_ANNOT_SQUIGGLY,
            Self::StrikeOut => sys::PDF_ANNOT_STRIKE_OUT,
            Self::Redact => sys::PDF_ANNOT_REDACT,
            Self::Stamp => sys::PDF_ANNOT_STAMP,
            Self::Caret => sys::PDF_ANNOT_CARET,
            Self::Ink => sys::PDF_ANNOT_INK,
            Self::Popup => sys::PDF_ANNOT_POPUP,
            Self::FileAttachment => sys::PDF_ANNOT_FILE_ATTACHMENT,
            Self::Sound => sys::PDF_ANNOT_SOUND,
            Self::Movie => sys::PDF_ANNOT_MOVIE,
            Self::RichMedia => sys::PDF_ANNOT_RICH_MEDIA,
            Self::Widget => sys::PDF_ANNOT_WIDGET,
            Self::Screen => sys::PDF_ANNOT_SCREEN,
            Self::PrinterMark => sys::PDF_ANNOT_PRINTER_MARK,
            Self::TrapNet => sys::PDF_ANNOT_TRAP_NET,
            Self::Watermark => sys::PDF_ANNOT_WATERMARK,
            Self::ThreeD => sys::PDF_ANNOT_3D,
            Self::Projection => sys::PDF_ANNOT_PROJECTION,
            Self::Unknown => return None,
        })
    }

    fn from_raw(raw: c_int) -> Self {
        match raw {
            sys::PDF_ANNOT_TEXT => Self::Text,
            sys::PDF_ANNOT_LINK => Self::Link,
            sys::PDF_ANNOT_FREE_TEXT => Self::FreeText,
            sys::PDF_ANNOT_LINE => Self::Line,
            sys::PDF_ANNOT_SQUARE => Self::Square,
            sys::PDF_ANNOT_CIRCLE => Self::Circle,
            sys::PDF_ANNOT_POLYGON => Self::Polygon,
            sys::PDF_ANNOT_POLY_LINE => Self::PolyLine,
            sys::PDF_ANNOT_HIGHLIGHT => Self::Highlight,
            sys::PDF_ANNOT_UNDERLINE => Self::Underline,
            sys::PDF_ANNOT_SQUIGGLY => Self::Squiggly,
            sys::PDF_ANNOT_STRIKE_OUT => Self::StrikeOut,
            sys::PDF_ANNOT_REDACT => Self::Redact,
            sys::PDF_ANNOT_STAMP => Self::Stamp,
            sys::PDF_ANNOT_CARET => Self::Caret,
            sys::PDF_ANNOT_INK => Self::Ink,
            sys::PDF_ANNOT_POPUP => Self::Popup,
            sys::PDF_ANNOT_FILE_ATTACHMENT => Self::FileAttachment,
            sys::PDF_ANNOT_SOUND => Self::Sound,
            sys::PDF_ANNOT_MOVIE => Self::Movie,
            sys::PDF_ANNOT_RICH_MEDIA => Self::RichMedia,
            sys::PDF_ANNOT_WIDGET => Self::Widget,
            sys::PDF_ANNOT_SCREEN => Self::Screen,
            sys::PDF_ANNOT_PRINTER_MARK => Self::PrinterMark,
            sys::PDF_ANNOT_TRAP_NET => Self::TrapNet,
            sys::PDF_ANNOT_WATERMARK => Self::Watermark,
            sys::PDF_ANNOT_3D => Self::ThreeD,
            sys::PDF_ANNOT_PROJECTION => Self::Projection,
            _ => Self::Unknown,
        }
    }
}

/// An annotation on a PDF page, which it borrows. Not `Send`.
#[derive(Debug)]
pub struct Annot<'page> {
    raw: NonNull<pdf_annot>,
    _page: PhantomData<&'page Page<'page>>,
}

impl Annot<'_> {
    fn info(&self) -> Result<(AnnotKind, PageRect)> {
        let (mut kind, mut rect) = (PDF_ANNOT_UNKNOWN, fz_rect::default());
        with_context(|ctx| {
            // SAFETY: the annotation is live and on its page's thread.
            check(|err| unsafe { ex_annot_info(ctx, self.raw.as_ptr(), &mut kind, &mut rect, err) })
        })?;
        Ok((AnnotKind::from_raw(kind), rect.into()))
    }

    /// The annotation's subtype.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the annotation's dictionary.
    pub fn kind(&self) -> Result<AnnotKind> {
        Ok(self.info()?.0)
    }

    /// Where the annotation sits on the page, in points.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the annotation's dictionary.
    pub fn rect(&self) -> Result<PageRect> {
        Ok(self.info()?.1)
    }

    /// The annotation's text (`/Contents`), empty when it has none.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the annotation's dictionary.
    pub fn contents(&self) -> Result<String> {
        with_context(|ctx| {
            let mut buf = ptr::null_mut();
            // SAFETY: the annotation is live and on its page's thread.
            check(|err| unsafe { ex_annot_contents(ctx, self.raw.as_ptr(), &mut buf, err) })?;
            // SAFETY: `buf` is a new buffer we own.
            Ok(unsafe { buffer::into_string(ctx, buf) })
        })
    }

    /// The annotation's id (`/NM`), empty when it has none.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the annotation's dictionary.
    pub fn id(&self) -> Result<String> {
        self.text(ID)
    }

    /// Everything the annotation model (K.14) keeps of the annotation.
    ///
    /// # Errors
    ///
    /// MuPDF can't read the annotation's dictionary.
    pub fn data(&self) -> Result<AnnotData> {
        let mut props = ex_annot_props::default();
        with_context(|ctx| {
            // SAFETY: the annotation is live and on its page's thread; `props` is ours.
            check(|err| unsafe { ex_annot_props_of(ctx, self.raw.as_ptr(), &mut props, err) })
        })?;
        let count = |n: c_int| usize::try_from(n).unwrap_or(0);
        let mut quads = vec![fz_quad::default(); count(props.quad_count)];
        let mut lengths: Vec<c_int> = vec![0; count(props.stroke_count)];
        let mut points = vec![fz_point::default(); count(props.point_count)];
        with_context(|ctx| {
            // SAFETY: as above; each array holds as many items as the props counted, which is what the shim writes.
            check(|err| unsafe {
                ex_annot_arrays(
                    ctx,
                    self.raw.as_ptr(),
                    quads.as_mut_ptr(),
                    lengths.as_mut_ptr(),
                    points.as_mut_ptr(),
                    err,
                )
            })
        })?;
        let points: Vec<PagePoint> = points.into_iter().map(PagePoint::from).collect();
        let kind = AnnotKind::from_raw(props.type_);
        let widths = if kind == AnnotKind::Ink {
            self.ink_widths()?
        } else {
            Vec::new()
        };
        let (strokes, points) = if kind == AnnotKind::Ink {
            let mut rest = points.as_slice();
            let strokes = lengths
                .iter()
                .map(|&length| {
                    let (stroke, after) = rest.split_at(count(length).min(rest.len()));
                    rest = after;
                    stroke.to_vec()
                })
                .collect();
            (strokes, Vec::new())
        } else {
            (Vec::new(), points)
        };
        let color_n = count(props.color_n).min(props.color.len());
        Ok(AnnotData {
            kind,
            id: self.id()?,
            author: self.text(AUTHOR)?,
            contents: self.contents()?,
            app_data: self.text(APP_DATA)?,
            group: self.text(GROUP)?,
            reply_to: self.text(REPLY_TO)?,
            state: self.text(STATE)?,
            layer: self.text(LAYER)?,
            icon: self.text(ICON)?,
            open: props.is_open != 0,
            intent: Intent::from_raw(props.intent),
            align: Align::from_raw(props.quadding),
            font: self.text(FONT)?,
            font_size: props.font_size,
            text_color: props.text_color[..count(props.text_color_n).min(4)].to_vec(),
            ends: [
                LineEnd::from_raw(props.line_start),
                LineEnd::from_raw(props.line_end),
            ],
            callout: props.callout[..count(props.callout_count).min(3)]
                .iter()
                .copied()
                .map(PagePoint::from)
                .collect(),
            fill: props.fill[..count(props.fill_n).min(4)].to_vec(),
            dash: props.dash[..count(props.dash_count).min(8)].to_vec(),
            cloud: (props.cloudy != 0).then_some(props.cloud_intensity),
            locked: props.locked != 0,
            multiply: props.multiply != 0,
            rect: props.rect.into(),
            color: props.color[..color_n].to_vec(),
            opacity: props.opacity,
            border: props.border,
            created: props.created,
            modified: props.modified,
            quads: quads.into_iter().map(Quad::from).collect(),
            strokes,
            points,
            widths,
            outline: Vec::new(),
            ink_effect_stops: Vec::new(),
            ink_effect_sparkles: false,
        })
    }

    /// An ink annotation's point widths (H.9), as many as its points; empty when it has none.
    fn ink_widths(&self) -> Result<Vec<f32>> {
        with_context(|ctx| {
            let mut count: c_int = 0;
            // SAFETY: the annotation is live and on its page's thread; no array is written with a capacity of 0.
            check(|err| unsafe {
                ex_annot_ink_widths(ctx, self.raw.as_ptr(), ptr::null_mut(), 0, &mut count, err)
            })?;
            let mut widths = vec![0.0_f32; usize::try_from(count).unwrap_or(0)];
            if widths.is_empty() {
                return Ok(widths);
            }
            // SAFETY: as above; `widths` holds `count` floats and the shim writes at most that many.
            check(|err| unsafe {
                ex_annot_ink_widths(
                    ctx,
                    self.raw.as_ptr(),
                    widths.as_mut_ptr(),
                    count,
                    &mut count,
                    err,
                )
            })?;
            Ok(widths)
        })
    }

    fn text(&self, which: c_int) -> Result<String> {
        with_context(|ctx| {
            let mut buf = ptr::null_mut();
            // SAFETY: the annotation is live and on its page's thread.
            check(|err| unsafe { ex_annot_text(ctx, self.raw.as_ptr(), which, &mut buf, err) })?;
            // SAFETY: `buf` is a new buffer we own.
            Ok(unsafe { buffer::into_string(ctx, buf) })
        })
    }
}

/// An annotation as the annotation model (K.14) reads and writes it, in page space (points, y down). The arrays
/// that don't apply to its kind are empty.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotData {
    /// Its subtype.
    pub kind: AnnotKind,
    /// Its id (`/NM`), which names it in edits.
    pub id: String,
    /// Who made it (`/T`); markup annotations only.
    pub author: String,
    /// Its text (`/Contents`).
    pub contents: String,
    /// The app's private key (its anchor and tags, K.28) as text; empty for none.
    pub app_data: String,
    /// The id of the annotation on its page it is grouped with (`/IRT` with `/RT /Group`: a "replace text" pair,
    /// A.2); empty for none.
    pub group: String,
    /// The id of the annotation on its page it answers (`/IRT` without `/RT /Group`: a reply in a comment thread,
    /// A.21); empty for none.
    pub reply_to: String,
    /// A reply's review state (`/State`: `Accepted`, `Rejected`, `Cancelled`, `Completed`, `None`, `Marked` or
    /// `Unmarked`), as the file names it; empty for none. Written with its `/StateModel` and hidden on the page.
    pub state: String,
    /// The name of the layer it is on (`/OC`, an optional content group: A.22); empty for none. Writing a name the
    /// document has no layer of makes one; writing none keeps another app's membership dictionary.
    pub layer: String,
    /// Its icon's name (`/Name`: a sticky note's or a stamp's, A.5), as the file has it; empty for none, which
    /// readers show as the kind's default.
    pub icon: String,
    /// Whether its note shows open in other readers (`/Open`: a sticky note's own, else its popup's).
    pub open: bool,
    /// A text box's kind (`/IT`, A.6); plain for the other kinds.
    pub intent: Intent,
    /// A text box's alignment (`/Q`).
    pub align: Align,
    /// A text box's font (`/DA`), MuPDF's name for a standard one: `Helv`, `TiRo` or `Cour`; empty for other kinds.
    pub font: String,
    /// A text box's text size in points; 0 for other kinds.
    pub font_size: f32,
    /// A text box's text colour, as `color`.
    pub text_color: Vec<f32>,
    /// A shape's fill (`/IC`), as `color`; empty for none (A.9).
    pub fill: Vec<f32>,
    /// Its border's dash pattern, dash and gap lengths in points (`/BS /D`); empty for a solid border (A.9).
    pub dash: Vec<f32>,
    /// A closed shape's cloudy border's intensity, from 0 to 2 (`/BE`); `None` for a plain border (A.10).
    pub cloud: Option<f32>,
    /// Whether it is locked (`/F` Locked): not to be moved, resized, deleted or restyled (A.12).
    pub locked: bool,
    /// Whether it darkens what is under it (PDF 2.0's `/BM /Multiply`): a highlighter pen's ink (H.3).
    pub multiply: bool,
    /// A line's, polyline's or polygon's start and end (`/LE`); a callout's arrow at its tip first (A.7, A.8).
    pub ends: [LineEnd; 2],
    /// A callout's leader line, its tip first (`/CL`): read whole, written from its tip alone (MuPDF draws the rest
    /// from the box); empty for the other kinds.
    pub callout: Vec<PagePoint>,
    /// Where it is: written for the kinds placed by a rectangle (notes, text boxes, shapes, stamps); read for all,
    /// as the area it covers.
    pub rect: PageRect,
    /// Its colour: no components (none), 1 (gray), 3 (RGB) or 4 (CMYK), each 0 to 1.
    pub color: Vec<f32>,
    /// 0 (clear) to 1.
    pub opacity: f32,
    /// Its border or stroke width in points, for the kinds that have one.
    pub border: f32,
    /// When it was made, in seconds since 1970 (UTC); markup annotations only.
    pub created: i64,
    /// When it last changed, as `created`.
    pub modified: i64,
    /// The text it marks (highlight, underline, squiggly, strikeout).
    pub quads: Vec<Quad>,
    /// Ink strokes.
    pub strokes: Vec<Vec<PagePoint>>,
    /// An ink annotation's width at each point of its strokes, in their order (the private `/EcclesiaWidths`
    /// key, H.9); empty for none.
    pub widths: Vec<f32>,
    /// The outlines an ink annotation's appearance fills instead of a constant-width line (H.9), page space; empty
    /// leaves MuPDF's appearance. Written only: reading gives none.
    pub outline: Vec<Vec<PagePoint>>,
    /// Gradient stops `(t, [r, g, b])` in `0.0..=1.0` for effect-ink appearances; empty for solid ink. Written only:
    /// reading gives none.
    pub ink_effect_stops: Vec<(f32, [f32; 3])>,
    /// Whether an effect-ink appearance paints subtle starlight sparkles clipped inside the stroke. Written only:
    /// reading gives `false`.
    pub ink_effect_sparkles: bool,
    /// A line's two ends, or a polygon's or polyline's vertices.
    pub points: Vec<PagePoint>,
}

impl AnnotData {
    /// Runs `write` with the shim's view of the annotation, which borrows from it.
    pub(crate) fn with_raw<T>(
        &self,
        write: impl FnOnce(&sys::ex_annot_write) -> Result<T>,
    ) -> Result<T> {
        let kind = self
            .kind
            .raw()
            .ok_or_else(|| MuError::argument("an annotation of unknown kind can't be written"))?;
        let text = |s: &str| {
            CString::new(s).map_err(|_| MuError::argument("annotation text contains a NUL"))
        };
        let (id, author, contents, app_data, group, icon, font) = (
            text(&self.id)?,
            text(&self.author)?,
            text(&self.contents)?,
            text(&self.app_data)?,
            text(&self.group)?,
            text(&self.icon)?,
            text(&self.font)?,
        );
        let (reply_to, state, layer) = (
            text(&self.reply_to)?,
            text(&self.state)?,
            text(&self.layer)?,
        );
        let count = |n: usize| c_int::try_from(n).map_err(|_| MuError::argument("too many points"));
        if self.color.len() > 4 || self.text_color.len() > 4 {
            return Err(MuError::argument("a colour has at most four components"));
        }
        let mut color = [0.0; 4];
        color[..self.color.len()].copy_from_slice(&self.color);
        let mut text_color = [0.0; 4];
        text_color[..self.text_color.len()].copy_from_slice(&self.text_color);
        if self.callout.len() > 3 {
            return Err(MuError::argument("a leader line has at most three points"));
        }
        let mut callout = [fz_point::default(); 3];
        for (slot, point) in callout.iter_mut().zip(&self.callout) {
            *slot = fz_point::from(*point);
        }
        if self.fill.len() > 4 || self.dash.len() > 8 {
            return Err(MuError::argument(
                "a fill has at most four components and a dash pattern at most eight lengths",
            ));
        }
        let mut fill = [0.0; 4];
        fill[..self.fill.len()].copy_from_slice(&self.fill);
        let mut dash = [0.0; 8];
        dash[..self.dash.len()].copy_from_slice(&self.dash);
        let quads: Vec<fz_quad> = self.quads.iter().copied().map(fz_quad::from).collect();
        let lengths = self
            .strokes
            .iter()
            .map(|stroke| count(stroke.len()))
            .collect::<Result<Vec<c_int>>>()?;
        let points: Vec<fz_point> = self
            .strokes
            .iter()
            .flatten()
            .chain(&self.points)
            .copied()
            .map(fz_point::from)
            .collect();
        if !self.widths.is_empty()
            && self.widths.len() != self.strokes.iter().map(Vec::len).sum::<usize>()
        {
            return Err(MuError::argument(
                "an ink annotation has one width per point",
            ));
        }
        let outline_lengths = self
            .outline
            .iter()
            .map(|ring| count(ring.len()))
            .collect::<Result<Vec<c_int>>>()?;
        let outline: Vec<fz_point> = self
            .outline
            .iter()
            .flatten()
            .copied()
            .map(fz_point::from)
            .collect();
        let raw = sys::ex_annot_write {
            id: id.as_ptr(),
            author: author.as_ptr(),
            contents: contents.as_ptr(),
            app_data: app_data.as_ptr(),
            group: group.as_ptr(),
            icon: icon.as_ptr(),
            font: font.as_ptr(),
            reply_to: reply_to.as_ptr(),
            state: state.as_ptr(),
            layer: layer.as_ptr(),
            props: ex_annot_props {
                type_: kind,
                rect: self.rect.into(),
                color_n: count(self.color.len())?,
                color,
                opacity: self.opacity,
                border: self.border,
                created: self.created,
                modified: self.modified,
                quad_count: count(quads.len())?,
                stroke_count: count(lengths.len())?,
                point_count: count(points.len())?,
                is_open: c_int::from(self.open),
                intent: self.intent.raw(),
                quadding: self.align.raw(),
                font_size: self.font_size,
                text_color_n: count(self.text_color.len())?,
                text_color,
                line_start: self.ends[0].raw(),
                line_end: self.ends[1].raw(),
                callout_count: count(self.callout.len())?,
                callout,
                fill_n: count(self.fill.len())?,
                fill,
                dash_count: count(self.dash.len())?,
                dash,
                cloudy: self.cloud.is_some().into(),
                cloud_intensity: self.cloud.unwrap_or_default(),
                locked: self.locked.into(),
                multiply: self.multiply.into(),
            },
            quads: quads.as_ptr(),
            stroke_lengths: lengths.as_ptr(),
            points: points.as_ptr(),
            widths: self.widths.as_ptr(),
            width_count: count(self.widths.len())?,
            outline_lengths: outline_lengths.as_ptr(),
            outline: outline.as_ptr(),
            outline_count: count(outline_lengths.len())?,
        };
        struct InkEffectGuard;
        impl Drop for InkEffectGuard {
            fn drop(&mut self) {
                // SAFETY: clears thread-local effect-ink stops; null pointers with count 0 are valid.
                unsafe {
                    sys::ex_set_ink_effect_for_write(ptr::null(), ptr::null(), 0, 0);
                }
            }
        }
        let _effect_guard = if self.ink_effect_stops.len() >= 2 {
            let positions: Vec<f32> = self.ink_effect_stops.iter().map(|&(t, _)| t).collect();
            let rgb: Vec<f32> = self
                .ink_effect_stops
                .iter()
                .flat_map(|&(_, stop_color)| stop_color)
                .collect();
            let stop_count = count(positions.len())?;
            // SAFETY: `positions` holds `stop_count` floats and `rgb` holds `stop_count * 3`
            // floats; the shim copies both arrays into thread-local storage before returning.
            unsafe {
                sys::ex_set_ink_effect_for_write(
                    positions.as_ptr(),
                    rgb.as_ptr(),
                    stop_count,
                    c_int::from(self.ink_effect_sparkles),
                );
            }
            Some(InkEffectGuard)
        } else {
            // SAFETY: clears any stale thread-local effect-ink stops before writing solid ink.
            unsafe {
                sys::ex_set_ink_effect_for_write(ptr::null(), ptr::null(), 0, 0);
            }
            None
        };
        write(&raw)
    }
}

impl Drop for Annot<'_> {
    fn drop(&mut self) {
        // SAFETY: we own this reference (the shim kept it).
        drop_with_context(|ctx| unsafe { ex_drop_annot(ctx, self.raw.as_ptr()) });
    }
}

/// A page's annotations, in order.
pub(crate) fn list<'page>(page: &'page Page<'_>) -> Result<Vec<Annot<'page>>> {
    let mut annots = Vec::new();
    with_context(|ctx| {
        let mut raw = ptr::null_mut();
        // SAFETY: the page is live and on its own thread.
        check(|err| unsafe { ex_first_annot(ctx, page.raw().as_ptr(), &mut raw, err) })?;
        while let Some(current) = NonNull::new(raw) {
            // Owned from here, so it is dropped even if the next step fails.
            annots.push(Annot {
                raw: current,
                _page: PhantomData,
            });
            raw = ptr::null_mut();
            // SAFETY: `current` is a live annotation of this page.
            check(|err| unsafe { ex_next_annot(ctx, current.as_ptr(), &mut raw, err) })?;
        }
        Ok(())
    })?;
    Ok(annots)
}
