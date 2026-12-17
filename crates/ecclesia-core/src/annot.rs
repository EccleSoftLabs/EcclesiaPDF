//! The annotation model (plan K.14, step 1): an annotation as the app thinks of it, whatever kind it is and whichever
//! file keeps it. Every annotation tool (A.1 to A.28) makes and changes these; [`crate::edit::Change`] writes them to
//! the PDF inside one operation, so they undo, are logged and are saved like every other edit.
//!
//! Positions are in page space: points from the page's top-left corner, y down, before the reader's rotation, as
//! MuPDF reports the page. An annotation is named by its id (the PDF's `/NM`), never by its place in the page's list.
//! The anchor, tags (K.28), category (A.17) and tape mark (H.4) live in a private key of the annotation's dictionary, so they travel with the file.
//!
//! Only the kinds the app makes are modelled; the others (links, form fields, sounds, other apps' own kinds) are left
//! in the file as they are: [`Annotation::from_data`] gives `None` for them and the model never writes them.

use std::time::{SystemTime, UNIX_EPOCH};

use ecclesia_ink::pens::InkEffect;
use ecclesia_ink::stroke::InkPoint;
pub use ecclesia_mupdf::{Align, LineEnd};
use ecclesia_mupdf::{AnnotData, AnnotKind, Document, Intent, PagePoint, PageRect, Quad};
use serde_json::{Map, Value, json};

use crate::anchor::{Quote, new_id};

/// Text markup over a run of text (A.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Markup {
    /// A highlight.
    Highlight,
    /// An underline.
    Underline,
    /// A squiggly underline.
    Squiggly,
    /// A strikeout.
    StrikeOut,
}

/// An annotation placed by a rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Boxed {
    /// A sticky note's icon (A.5).
    Note,
    /// A box of text drawn on the page (A.6).
    FreeText,
    /// Text typed onto the page as on a typewriter, with no box (A.6): a free-text annotation whose intent says so.
    Typewriter,
    /// A rectangle (A.8).
    Square,
    /// An ellipse (A.8).
    Circle,
    /// A stamp (A.10).
    Stamp,
    /// An insertion caret (A.2).
    Caret,
}

/// An annotation drawn through points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Path {
    /// A closed polygon.
    Polygon,
    /// An open polyline.
    PolyLine,
}

/// Visual shape of a resizable, re-shapable block highlight annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BlockHighlightShape {
    /// Sharp-cornered rectangle (`Shape::Boxed(Boxed::Square, rect)`).
    #[default]
    Rectangle,
    /// Curved-edge rounded rectangle (`Shape::Path(Path::Polygon, rounded_rect_points(rect))`).
    RoundedRect,
    /// Ellipse (`Shape::Boxed(Boxed::Circle, rect)`).
    Oval,
    /// Scalloped/cloudy rectangle (`Shape::Boxed(Boxed::Square, rect)` with `cloud = Some(1.0)`).
    Cloud,
}

impl BlockHighlightShape {
    /// Every supported block highlight shape, in picker order.
    pub const ALL: [Self; 4] = [Self::Rectangle, Self::RoundedRect, Self::Oval, Self::Cloud];

    /// Stable serialized name of this shape.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rectangle => "rectangle",
            Self::RoundedRect => "rounded_rect",
            Self::Oval => "oval",
            Self::Cloud => "cloud",
        }
    }

    /// Parses a shape from its serialized name (`"rectangle"`, `"rounded_rect"`, `"oval"`, `"cloud"`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "rectangle" => Some(Self::Rectangle),
            "rounded_rect" => Some(Self::RoundedRect),
            "oval" => Some(Self::Oval),
            "cloud" => Some(Self::Cloud),
            _ => None,
        }
    }

    /// Builds a smooth 32-vertex (8 points per corner arc) clockwise polygon with rounded corners
    /// inside the normalized `rect`.
    #[must_use]
    pub fn rounded_rect_points(rect: PageRect) -> Vec<PagePoint> {
        let x0 = rect.x0.min(rect.x1);
        let y0 = rect.y0.min(rect.y1);
        let x1 = rect.x0.max(rect.x1);
        let y1 = rect.y0.max(rect.y1);
        let w = x1 - x0;
        let h = y1 - y0;
        let r = (w.min(h) * 0.18)
            .clamp(3.0, 18.0)
            .min(w * 0.45)
            .min(h * 0.45);
        let corners = [
            (
                x0 + r,
                y0 + r,
                std::f32::consts::PI,
                1.5 * std::f32::consts::PI,
            ),
            (
                x1 - r,
                y0 + r,
                1.5 * std::f32::consts::PI,
                std::f32::consts::TAU,
            ),
            (x1 - r, y1 - r, 0.0, std::f32::consts::FRAC_PI_2),
            (
                x0 + r,
                y1 - r,
                std::f32::consts::FRAC_PI_2,
                std::f32::consts::PI,
            ),
        ];
        const STEPS: u8 = 8;
        let mut points = Vec::with_capacity(corners.len() * usize::from(STEPS));
        for (cx, cy, start, end) in corners {
            for step in 0..STEPS {
                let t = f32::from(step) / f32::from(STEPS - 1);
                let angle = start + (end - start) * t;
                points.push(PagePoint {
                    x: (cx + r * angle.cos()).clamp(x0, x1),
                    y: (cy + r * angle.sin()).clamp(y0, y1),
                });
            }
        }
        points
    }

    /// Converts this shape kind into its underlying PDF [`Shape`] and optional cloudy-border
    /// intensity for the normalized bounding rectangle `rect`.
    #[must_use]
    pub fn into_shape(self, rect: PageRect) -> (Shape, Option<f32>) {
        let rect = PageRect {
            x0: rect.x0.min(rect.x1),
            y0: rect.y0.min(rect.y1),
            x1: rect.x0.max(rect.x1),
            y1: rect.y0.max(rect.y1),
        };
        match self {
            Self::Rectangle => (Shape::Boxed(Boxed::Square, rect), None),
            Self::RoundedRect => (
                Shape::Path(Path::Polygon, Self::rounded_rect_points(rect)),
                None,
            ),
            Self::Oval => (Shape::Boxed(Boxed::Circle, rect), None),
            Self::Cloud => (Shape::Boxed(Boxed::Square, rect), Some(1.0)),
        }
    }
}

/// What an annotation looks like on the page and where: its kind and its geometry together, so a kind never carries
/// the wrong geometry.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// Markup over text, one quad per line run.
    Markup(Markup, Vec<Quad>),
    /// A kind placed by a rectangle.
    Boxed(Boxed, PageRect),
    /// Freehand ink, one list of points per stroke.
    Ink(Vec<Vec<PagePoint>>),
    /// A straight line from one end to the other.
    Line(PagePoint, PagePoint),
    /// A polygon or polyline through its vertices.
    Path(Path, Vec<PagePoint>),
    /// A text box with a leader line to the point it is about, its tip (A.7): a free-text annotation whose intent
    /// says so. The line runs from the tip to the box's edge, so it follows the box when the box moves.
    Callout(PageRect, PagePoint),
}

impl Shape {
    /// MuPDF's kind for it.
    fn kind(&self) -> AnnotKind {
        match self {
            Self::Markup(Markup::Highlight, _) => AnnotKind::Highlight,
            Self::Markup(Markup::Underline, _) => AnnotKind::Underline,
            Self::Markup(Markup::Squiggly, _) => AnnotKind::Squiggly,
            Self::Markup(Markup::StrikeOut, _) => AnnotKind::StrikeOut,
            Self::Boxed(Boxed::Note, _) => AnnotKind::Text,
            Self::Boxed(Boxed::FreeText | Boxed::Typewriter, _) => AnnotKind::FreeText,
            Self::Boxed(Boxed::Square, _) => AnnotKind::Square,
            Self::Boxed(Boxed::Circle, _) => AnnotKind::Circle,
            Self::Boxed(Boxed::Stamp, _) => AnnotKind::Stamp,
            Self::Boxed(Boxed::Caret, _) => AnnotKind::Caret,
            Self::Ink(_) => AnnotKind::Ink,
            Self::Line(..) => AnnotKind::Line,
            Self::Path(Path::Polygon, _) => AnnotKind::Polygon,
            Self::Path(Path::PolyLine, _) => AnnotKind::PolyLine,
            Self::Callout(..) => AnnotKind::FreeText,
        }
    }

    /// Whether the kind has a border or stroke width (PDF's `/BS`); the others draw at their own.
    #[must_use]
    pub fn has_width(&self) -> bool {
        matches!(
            self,
            Self::Boxed(Boxed::FreeText | Boxed::Square | Boxed::Circle, _)
                | Self::Callout(..)
                | Self::Ink(_)
                | Self::Line(..)
                | Self::Path(..)
        )
    }
}

/// A text box's font: one of the standard fonts every PDF reader has, so the box looks the same in each (A.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Font {
    /// Helvetica.
    #[default]
    Sans,
    /// Times.
    Serif,
    /// Courier, a typewriter's.
    Mono,
}

impl Font {
    /// Every font, in the order the inspector offers them.
    pub const ALL: [Self; 3] = [Self::Sans, Self::Serif, Self::Mono];

    /// The name MuPDF gives it in a text box's `/DA`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Sans => "Helv",
            Self::Serif => "TiRo",
            Self::Mono => "Cour",
        }
    }

    /// The font MuPDF names `name`; sans for any other.
    #[must_use]
    pub fn of(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|font| font.name() == name)
            .unwrap_or_default()
    }
}

/// How a text box's text is drawn (A.6): PDF's `/DA` and `/Q`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    /// Its font.
    pub font: Font,
    /// Its size in points.
    pub size: f32,
    /// Its colour, RGB from 0 to 1; a text box's border is drawn in it too.
    pub color: [f32; 3],
    /// How its lines are aligned.
    pub align: Align,
}

impl TextStyle {
    /// The size a text box's text gets when its file gives none (MuPDF's and Acrobat's).
    pub const SIZE: f32 = 12.0;
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: Font::Sans,
            size: Self::SIZE,
            color: [0.0; 3],
            align: Align::Left,
        }
    }
}

/// How an annotation is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Its colour, RGB from 0 to 1; `None` for none (a shape's outline left out). A text box's is its background.
    pub color: Option<[f32; 3]>,
    /// 0 (clear) to 1.
    pub opacity: f32,
    /// Its border or stroke width in points, for the kinds that have one ([`Shape::has_width`]).
    pub width: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            color: Some([1.0, 0.85, 0.0]),
            opacity: 1.0,
            width: 1.0,
        }
    }
}

/// A reply's review state in a comment thread (A.21): PDF's `/State`, with its `/StateModel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    /// The reviewer agrees.
    Accepted,
    /// The reviewer disagrees.
    Rejected,
    /// The comment no longer applies.
    Cancelled,
    /// What it asks for is done.
    Completed,
    /// A status set earlier is taken back (PDF's `None`).
    Cleared,
    /// Ticked off by the reader (the Marked model, which Acrobat's check mark writes).
    Marked,
    /// The tick taken off again.
    Unmarked,
}

impl Status {
    /// The review statuses a reader sets, in Acrobat's order.
    pub const REVIEW: [Self; 5] = [
        Self::Accepted,
        Self::Rejected,
        Self::Cancelled,
        Self::Completed,
        Self::Cleared,
    ];

    /// Its name in the file (`/State`).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Accepted => "Accepted",
            Self::Rejected => "Rejected",
            Self::Cancelled => "Cancelled",
            Self::Completed => "Completed",
            Self::Cleared => "None",
            Self::Marked => "Marked",
            Self::Unmarked => "Unmarked",
        }
    }

    /// The status the file names `name`, or `None` for a name no model has.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Marked, Self::Unmarked]
            .into_iter()
            .chain(Self::REVIEW)
            .find(|status| status.name() == name)
    }

    /// Whether it belongs to the Marked model rather than the Review one.
    #[must_use]
    pub fn is_mark(self) -> bool {
        matches!(self, Self::Marked | Self::Unmarked)
    }
}

/// An annotation as the app keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    /// Its id, a UUID kept in the PDF's `/NM`.
    pub id: String,
    /// Its page, counting from zero.
    pub page: usize,
    /// Its kind and where it is.
    pub shape: Shape,
    /// How it is drawn.
    pub style: Style,
    /// Who made it.
    pub author: String,
    /// When it was made, in seconds since 1970 (UTC).
    pub created: i64,
    /// When it last changed, as `created`.
    pub modified: i64,
    /// Its text: a note's, a text box's, a highlight's comment.
    pub contents: String,
    /// The reader's tags (A.25).
    pub tags: Vec<String>,
    /// The text under it, to find it again in another version of the document (K.28).
    pub anchor: Option<Quote>,
    /// The id of the annotation on its page it goes with: a "replace text" strikeout names its caret (A.2).
    pub group: Option<String>,
    /// The id of the annotation on its page it answers: a reply in a comment thread (A.21). Replies aren't drawn on
    /// the page; they are read in their thread.
    pub reply_to: Option<String>,
    /// A reply's review status (A.21); `None` for a reply that is only text, and for everything else.
    pub state: Option<Status>,
    /// The name of the layer it is on (A.22): hidden with it; `None` for none.
    pub layer: Option<String>,
    /// Its semantic category's key (A.17), such as `claim`; `None` for none.
    pub category: Option<String>,
    /// Its icon's name (PDF's `/Name`): a sticky note's (A.5) or a stamp's; empty for none, which readers draw as
    /// the kind's default.
    pub icon: String,
    /// Whether other readers show its note open (PDF's `/Open`): a sticky note's own, or its popup's (A.4, A.5).
    pub open: bool,
    /// A text box's text style (A.6); the default for the other kinds, which don't keep one.
    pub text: TextStyle,
    /// How a line, polyline or polygon starts and ends (A.8), or a callout's leader line ends at its tip (the first,
    /// A.7); none for the other kinds.
    pub ends: [LineEnd; 2],
    /// A rectangle's, ellipse's or polygon's fill, RGB from 0 to 1; `None` for none (A.9).
    pub fill: Option<[f32; 3]>,
    /// Its border's dash pattern, dash and gap lengths in points; empty for a solid border (A.9).
    pub dash: Vec<f32>,
    /// A closed shape's cloudy border's intensity, from 0 to 2; `None` for a plain border (A.10).
    pub cloud: Option<f32>,
    /// Whether it is locked (PDF's `/F` Locked): not to be moved, resized, deleted or restyled; its note can still
    /// be written (A.12).
    pub locked: bool,
    /// Whether it darkens what is under it (PDF 2.0's `/BM /Multiply`), so text under it stays as dark: a
    /// highlighter pen's ink (H.3).
    pub multiply: bool,
    /// An ink drawing's width at each point, one list per stroke of its [`Shape::Ink`] (H.9): a pressure pen's
    /// stroke, saved with an appearance that follows it. An empty list, or one that doesn't match its stroke's
    /// points, is a stroke of the style's one width.
    pub widths: Vec<Vec<f32>>,
    /// Whether it is tape (H.4): an opaque strip over what it hides, revealed and hidden again with a tap. Kept in the
    /// private key: other readers show a plain bar.
    pub tape: bool,
    /// Whether this annotation is a resizable, re-shapable block highlight, and its current shape.
    /// Kept in the private key so PDF viewers still render it as a native filled shape.
    pub block_highlight: Option<BlockHighlightShape>,
    /// Optional user-dragged display position for this annotation's margin/callout icon in PDF
    /// page coordinates (`None` = automatic nearest left/right page margin placement).
    pub icon_pos: Option<PagePoint>,
    /// Optional multi-stop ink effect name (for example `"cosmic_nebula"` or `"brushed_gold"`).
    /// Kept in the private key so PDF viewers still render the embedded gradient appearance stream.
    pub ink_effect: Option<String>,
}

impl Annotation {
    /// A new annotation on page `page`, with a new id, made and changed now.
    #[must_use]
    pub fn new(page: usize, shape: Shape, style: Style, author: &str) -> Self {
        let now = now();
        Self {
            id: new_id(),
            page,
            shape,
            style,
            author: author.to_owned(),
            created: now,
            modified: now,
            contents: String::new(),
            tags: Vec::new(),
            anchor: None,
            group: None,
            reply_to: None,
            state: None,
            layer: None,
            category: None,
            icon: String::new(),
            open: false,
            text: TextStyle::default(),
            ends: [LineEnd::None; 2],
            fill: None,
            dash: Vec::new(),
            cloud: None,
            locked: false,
            multiply: false,
            widths: Vec::new(),
            tape: false,
            block_highlight: None,
            icon_pos: None,
            ink_effect: None,
        }
    }

    /// Whether it answers another annotation in a comment thread (A.21), and so isn't on the page.
    #[must_use]
    pub fn is_reply(&self) -> bool {
        self.reply_to.is_some()
    }

    /// Whether it is a text box, boxed or typed (A.6).
    #[must_use]
    pub fn is_text_box(&self) -> bool {
        matches!(
            self.shape,
            Shape::Boxed(Boxed::FreeText | Boxed::Typewriter, _) | Shape::Callout(..)
        )
    }

    /// Whether clicking this annotation opens the floating highlight action popup (text markups and
    /// resizable block highlights).
    #[must_use]
    pub fn is_highlight_popup_target(&self) -> bool {
        matches!(self.shape, Shape::Markup(..)) || self.block_highlight.is_some()
    }

    /// The annotation `data` (read from page `page`) is, or `None` when the model doesn't keep its kind.
    #[must_use]
    pub fn from_data(page: usize, data: &AnnotData) -> Option<Self> {
        let shape = match data.kind {
            AnnotKind::Highlight => Shape::Markup(Markup::Highlight, data.quads.clone()),
            AnnotKind::Underline => Shape::Markup(Markup::Underline, data.quads.clone()),
            AnnotKind::Squiggly => Shape::Markup(Markup::Squiggly, data.quads.clone()),
            AnnotKind::StrikeOut => Shape::Markup(Markup::StrikeOut, data.quads.clone()),
            AnnotKind::Text => Shape::Boxed(Boxed::Note, data.rect),
            AnnotKind::FreeText if data.intent == Intent::Typewriter => {
                Shape::Boxed(Boxed::Typewriter, data.rect)
            }
            AnnotKind::FreeText if data.intent == Intent::Callout => {
                // One with no line yet points at its box's top left.
                let tip = data.callout.first().copied().unwrap_or(PagePoint {
                    x: data.rect.x0,
                    y: data.rect.y0,
                });
                Shape::Callout(data.rect, tip)
            }
            AnnotKind::FreeText => Shape::Boxed(Boxed::FreeText, data.rect),
            AnnotKind::Square => Shape::Boxed(Boxed::Square, data.rect),
            AnnotKind::Circle => Shape::Boxed(Boxed::Circle, data.rect),
            AnnotKind::Stamp => Shape::Boxed(Boxed::Stamp, data.rect),
            AnnotKind::Caret => Shape::Boxed(Boxed::Caret, data.rect),
            AnnotKind::Ink => Shape::Ink(data.strokes.clone()),
            AnnotKind::Line => match data.points[..] {
                [a, b] => Shape::Line(a, b),
                _ => return None,
            },
            AnnotKind::Polygon => Shape::Path(Path::Polygon, data.points.clone()),
            AnnotKind::PolyLine => Shape::Path(Path::PolyLine, data.points.clone()),
            _ => return None,
        };
        let private = serde_json::from_str::<Value>(&data.app_data).ok();
        let private = private.as_ref().and_then(Value::as_object);
        let tags = private
            .and_then(|object| object.get("tags")?.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|tag| tag.as_str().map(str::to_owned))
            .collect();
        let anchor = private.and_then(|object| quote_from_json(object.get("anchor")?));
        let category =
            private.and_then(|object| Some(object.get("category")?.as_str()?.to_owned()));
        let tape = private
            .and_then(|object| object.get("tape")?.as_bool())
            .unwrap_or(false);
        let block_highlight = private
            .and_then(|object| object.get("blockHighlight")?.as_str())
            .and_then(BlockHighlightShape::from_name);
        let callout_icon = private
            .and_then(|object| object.get("callout_icon")?.as_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let icon = if data.icon.is_empty() {
            callout_icon.unwrap_or_default()
        } else {
            data.icon.clone()
        };
        let icon_pos = private.and_then(|object| point_from_json(object.get("icon_pos")?));
        let ink_effect = private
            .and_then(|object| object.get("ink_effect")?.as_str())
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("solid"))
            .map(str::to_owned);
        let text = if data.kind == AnnotKind::FreeText {
            TextStyle {
                font: Font::of(&data.font),
                size: if data.font_size > 0.0 {
                    data.font_size
                } else {
                    TextStyle::SIZE
                },
                color: rgb(&data.text_color).unwrap_or_default(),
                align: data.align,
            }
        } else {
            TextStyle::default()
        };
        Some(Self {
            id: data.id.clone(),
            page,
            style: Style {
                color: rgb(&data.color),
                opacity: data.opacity,
                width: if shape.has_width() { data.border } else { 0.0 },
            },
            shape,
            author: data.author.clone(),
            created: data.created,
            modified: data.modified,
            contents: data.contents.clone(),
            tags,
            anchor,
            group: (!data.group.is_empty()).then(|| data.group.clone()),
            reply_to: (!data.reply_to.is_empty()).then(|| data.reply_to.clone()),
            state: Status::from_name(&data.state),
            layer: (!data.layer.is_empty()).then(|| data.layer.clone()),
            category,
            icon,
            open: data.open,
            text,
            ends: data.ends,
            fill: rgb(&data.fill),
            dash: data.dash.clone(),
            cloud: data.cloud,
            locked: data.locked,
            multiply: data.multiply,
            widths: ink_widths(&data.strokes, &data.widths),
            tape,
            block_highlight,
            icon_pos,
            ink_effect,
        })
    }

    /// The annotation as MuPDF writes it.
    #[must_use]
    pub fn to_data(&self) -> AnnotData {
        let (mut quads, mut strokes, mut points, mut rect) =
            (Vec::new(), Vec::new(), Vec::new(), PageRect::default());
        match &self.shape {
            Shape::Markup(_, q) => quads.clone_from(q),
            Shape::Boxed(_, r) => rect = *r,
            Shape::Ink(s) => strokes.clone_from(s),
            Shape::Line(a, b) => points = vec![*a, *b],
            Shape::Path(_, v) => points.clone_from(v),
            Shape::Callout(r, _) => rect = *r,
        }
        let text = self.is_text_box().then_some(self.text);
        let parsed_effect = if matches!(self.shape, Shape::Ink(_)) {
            self.ink_effect
                .as_deref()
                .and_then(InkEffect::parse)
                .filter(|effect| effect.is_effect())
        } else {
            None
        };
        let ink_effect_stops = parsed_effect
            .map(|effect| {
                effect
                    .gradient_stops()
                    .iter()
                    .map(|&(t, hex)| (t, rgb_from_hex(hex)))
                    .collect()
            })
            .unwrap_or_default();
        let ink_effect_sparkles = parsed_effect.is_some_and(InkEffect::has_sparkles);
        let force_outline = parsed_effect.is_some();
        AnnotData {
            kind: self.shape.kind(),
            id: self.id.clone(),
            author: self.author.clone(),
            contents: self.contents.clone(),
            app_data: self.private_json(),
            group: self.group.clone().unwrap_or_default(),
            reply_to: self.reply_to.clone().unwrap_or_default(),
            state: self
                .state
                .map(|state| state.name().to_owned())
                .unwrap_or_default(),
            layer: self.layer.clone().unwrap_or_default(),
            icon: self.icon.clone(),
            open: self.open,
            intent: match self.shape {
                Shape::Boxed(Boxed::Typewriter, _) => Intent::Typewriter,
                Shape::Callout(..) => Intent::Callout,
                _ => Intent::Plain,
            },
            ends: self.ends,
            callout: match self.shape {
                Shape::Callout(_, tip) => vec![tip],
                _ => Vec::new(),
            },
            align: text.map(|text| text.align).unwrap_or_default(),
            font: text
                .map(|text| text.font.name().to_owned())
                .unwrap_or_default(),
            font_size: text.map_or(0.0, |text| text.size),
            text_color: text.map(|text| Vec::from(text.color)).unwrap_or_default(),
            fill: self.fill.map(Vec::from).unwrap_or_default(),
            dash: self.dash.clone(),
            cloud: self.cloud,
            locked: self.locked,
            multiply: self.multiply,
            rect,
            color: self.style.color.map(Vec::from).unwrap_or_default(),
            opacity: self.style.opacity,
            border: self.style.width,
            created: self.created,
            modified: self.modified,
            widths: flat_widths(&strokes, &self.widths, self.style.width),
            outline: ink_outline(&strokes, &self.widths, self.style.width, force_outline),
            ink_effect_stops,
            ink_effect_sparkles,
            quads,
            strokes,
            points,
        }
    }

    /// The private key's text: the tags, the anchor, the category, callout icon metadata and icon
    /// placement, empty when there are none.
    fn private_json(&self) -> String {
        let mut object = Map::new();
        if !self.tags.is_empty() {
            object.insert("tags".into(), json!(self.tags));
        }
        if let Some(anchor) = &self.anchor {
            object.insert("anchor".into(), quote_to_json(anchor));
        }
        if let Some(category) = &self.category {
            object.insert("category".into(), json!(category));
        }
        if self.tape {
            object.insert("tape".into(), json!(true));
        }
        if let Some(shape) = self.block_highlight {
            object.insert("blockHighlight".into(), json!(shape.name()));
        }
        if !self.icon.is_empty()
            && !matches!(self.shape, Shape::Boxed(Boxed::Note | Boxed::Stamp, _))
        {
            object.insert("callout_icon".into(), json!(self.icon));
        }
        if let Some(pos) = self.icon_pos
            && pos.x.is_finite()
            && pos.y.is_finite()
        {
            object.insert("icon_pos".into(), json!([pos.x, pos.y]));
        }
        if let Some(effect) = self
            .ink_effect
            .as_deref()
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("solid"))
        {
            object.insert("ink_effect".into(), json!(effect));
        }
        if object.is_empty() {
            String::new()
        } else {
            Value::Object(object).to_string()
        }
    }

    /// The annotation as the operation log writes it, and the annotation clipboard (A.13).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let (shape, geometry) = match &self.shape {
            Shape::Markup(kind, quads) => (
                format!("{kind:?}"),
                Value::Array(quads.iter().map(quad_to_json).collect()),
            ),
            Shape::Boxed(kind, r) => (format!("{kind:?}"), json!([r.x0, r.y0, r.x1, r.y1])),
            Shape::Ink(strokes) => (
                "Ink".to_owned(),
                Value::Array(strokes.iter().map(|s| points_to_json(s)).collect()),
            ),
            Shape::Line(a, b) => ("Line".to_owned(), points_to_json(&[*a, *b])),
            Shape::Path(kind, vertices) => (format!("{kind:?}"), points_to_json(vertices)),
            Shape::Callout(r, tip) => (
                "Callout".to_owned(),
                json!([r.x0, r.y0, r.x1, r.y1, tip.x, tip.y]),
            ),
        };
        let mut value = json!({
            "id": self.id,
            "page": self.page,
            "shape": shape,
            "geometry": geometry,
            "color": self.style.color,
            "opacity": self.style.opacity,
            "width": self.style.width,
            "author": self.author,
            "created": self.created,
            "modified": self.modified,
            "contents": self.contents,
            "tags": self.tags,
            "anchor": self.anchor.as_ref().map(quote_to_json),
            "group": self.group,
            "reply_to": self.reply_to,
            "state": self.state.map(Status::name),
            "layer": self.layer,
            "category": self.category,
            "icon": self.icon,
            "open": self.open,
            "ends": self.ends.map(|end| format!("{end:?}")),
            "fill": self.fill,
            "dash": self.dash,
            "cloud": self.cloud,
            "locked": self.locked,
            "multiply": self.multiply,
            "widths": self.widths,
            "tape": self.tape,
            "blockHighlight": self.block_highlight.map(BlockHighlightShape::name),
            "text": self.is_text_box().then(|| json!({
                "font": self.text.font.name(),
                "size": self.text.size,
                "color": self.text.color,
                "align": format!("{:?}", self.text.align),
            })),
        });
        if let Some(pos) = self.icon_pos
            && pos.x.is_finite()
            && pos.y.is_finite()
            && let Some(object) = value.as_object_mut()
        {
            object.insert("icon_pos".into(), json!([pos.x, pos.y]));
        }
        if let Some(effect) = self
            .ink_effect
            .as_deref()
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("solid"))
            && let Some(object) = value.as_object_mut()
        {
            object.insert("ink_effect".into(), json!(effect));
        }
        value
    }

    /// The annotation the log, or the annotation clipboard, wrote as `value`.
    #[must_use]
    pub fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |key: &str| Some(object.get(key)?.as_str()?.to_owned());
        let number = |key: &str| object.get(key)?.as_f64().map(|n| n as f32);
        let geometry = object.get("geometry")?;
        let shape = match object.get("shape")?.as_str()? {
            "Highlight" => Shape::Markup(Markup::Highlight, quads_from_json(geometry)?),
            "Underline" => Shape::Markup(Markup::Underline, quads_from_json(geometry)?),
            "Squiggly" => Shape::Markup(Markup::Squiggly, quads_from_json(geometry)?),
            "StrikeOut" => Shape::Markup(Markup::StrikeOut, quads_from_json(geometry)?),
            "Note" => Shape::Boxed(Boxed::Note, rect_from_json(geometry)?),
            "FreeText" => Shape::Boxed(Boxed::FreeText, rect_from_json(geometry)?),
            "Typewriter" => Shape::Boxed(Boxed::Typewriter, rect_from_json(geometry)?),
            "Square" => Shape::Boxed(Boxed::Square, rect_from_json(geometry)?),
            "Circle" => Shape::Boxed(Boxed::Circle, rect_from_json(geometry)?),
            "Stamp" => Shape::Boxed(Boxed::Stamp, rect_from_json(geometry)?),
            "Caret" => Shape::Boxed(Boxed::Caret, rect_from_json(geometry)?),
            "Ink" => Shape::Ink(
                geometry
                    .as_array()?
                    .iter()
                    .map(points_from_json)
                    .collect::<Option<_>>()?,
            ),
            "Line" => match points_from_json(geometry)?[..] {
                [a, b] => Shape::Line(a, b),
                _ => return None,
            },
            "Polygon" => Shape::Path(Path::Polygon, points_from_json(geometry)?),
            "PolyLine" => Shape::Path(Path::PolyLine, points_from_json(geometry)?),
            "Callout" => match floats(geometry)?[..] {
                [x0, y0, x1, y1, x, y] => {
                    Shape::Callout(PageRect { x0, y0, x1, y1 }, PagePoint { x, y })
                }
                _ => return None,
            },
            _ => return None,
        };
        let color = match object.get("color")? {
            Value::Null => None,
            value => Some(<[f32; 3]>::try_from(floats(value)?).ok()?),
        };
        Some(Self {
            id: text("id")?,
            page: usize::try_from(object.get("page")?.as_u64()?).ok()?,
            shape,
            style: Style {
                color,
                opacity: number("opacity")?,
                width: number("width")?,
            },
            author: text("author")?,
            created: object.get("created")?.as_i64()?,
            modified: object.get("modified")?.as_i64()?,
            contents: text("contents")?,
            tags: object
                .get("tags")?
                .as_array()?
                .iter()
                .map(|tag| Some(tag.as_str()?.to_owned()))
                .collect::<Option<_>>()?,
            anchor: match object.get("anchor")? {
                Value::Null => None,
                value => Some(quote_from_json(value)?),
            },
            // Logs written before A.2 have no group, and before A.5 no icon or open state.
            group: object
                .get("group")
                .and_then(Value::as_str)
                .map(str::to_owned),
            // Before A.21 none answered another.
            reply_to: text("reply_to"),
            state: text("state").as_deref().and_then(Status::from_name),
            // Before A.22 none was on a layer.
            layer: text("layer"),
            // Before A.17 none had a category.
            category: text("category"),
            icon: text("icon").unwrap_or_default(),
            open: object.get("open").and_then(Value::as_bool).unwrap_or(false),
            // Before A.6 no text box kept a style.
            text: object
                .get("text")
                .and_then(text_style_from_json)
                .unwrap_or_default(),
            // Before A.7 none kept its line endings.
            ends: object
                .get("ends")
                .and_then(ends_from_json)
                .unwrap_or_default(),
            // Before A.9 none kept a fill or dashes.
            fill: object
                .get("fill")
                .and_then(floats)
                .and_then(|fill| <[f32; 3]>::try_from(fill).ok()),
            dash: object.get("dash").and_then(floats).unwrap_or_default(),
            // Before A.10 none had a cloudy border.
            cloud: object
                .get("cloud")
                .and_then(Value::as_f64)
                .map(|intensity| intensity as f32),
            // Before A.12 none was locked.
            locked: object
                .get("locked")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            // Before H.3 none multiplied.
            multiply: object
                .get("multiply")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            // Before H.9 every stroke had one width.
            widths: object
                .get("widths")
                .and_then(Value::as_array)
                .map(|strokes| strokes.iter().filter_map(floats).collect())
                .unwrap_or_default(),
            // Before H.4 nothing was tape.
            tape: object
                .get("tape")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            // Earlier logs had no block highlight metadata.
            block_highlight: object
                .get("blockHighlight")
                .and_then(Value::as_str)
                .and_then(BlockHighlightShape::from_name),
            // Earlier logs had no custom icon placement.
            icon_pos: object.get("icon_pos").and_then(point_from_json),
            // Earlier logs had no effect-ink metadata.
            ink_effect: text("ink_effect")
                .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("solid")),
        })
    }
}

/// The widths `flat` holds (one per point of `strokes`, in order, as the file keeps them), one list per stroke; none
/// when it doesn't hold one per point.
fn ink_widths(strokes: &[Vec<PagePoint>], flat: &[f32]) -> Vec<Vec<f32>> {
    if flat.is_empty() || flat.len() != strokes.iter().map(Vec::len).sum::<usize>() {
        return Vec::new();
    }
    let mut rest = flat;
    strokes
        .iter()
        .map(|stroke| {
            let (widths, after) = rest.split_at(stroke.len());
            rest = after;
            widths.to_vec()
        })
        .collect()
}

/// Each point of `strokes` with its width: its stroke's own from `widths` when it has one per point, else `even`.
fn ink_points(strokes: &[Vec<PagePoint>], widths: &[Vec<f32>], even: f32) -> Vec<Vec<InkPoint>> {
    strokes
        .iter()
        .enumerate()
        .map(|(at, stroke)| {
            let own = widths.get(at).filter(|w| w.len() == stroke.len());
            stroke
                .iter()
                .enumerate()
                .map(|(k, p)| InkPoint {
                    x: p.x,
                    y: p.y,
                    width: own.map_or(even, |w| w[k]),
                })
                .collect()
        })
        .collect()
}

/// Whether any stroke of `strokes` changes width along it: a pressure pen's, which the file keeps point by point.
fn varies(strokes: &[Vec<PagePoint>], widths: &[Vec<f32>], even: f32) -> bool {
    ink_points(strokes, widths, even)
        .iter()
        .any(|stroke| !ecclesia_ink::outline::is_even(stroke))
}

/// The widths the file keeps (H.9): every point's, in order, when a stroke changes width along it; none otherwise.
fn flat_widths(strokes: &[Vec<PagePoint>], widths: &[Vec<f32>], even: f32) -> Vec<f32> {
    if !varies(strokes, widths, even) {
        return Vec::new();
    }
    ink_points(strokes, widths, even)
        .iter()
        .flatten()
        .map(|p| p.width)
        .collect()
}

/// The outlines an ink drawing's appearance fills (H.9), when a stroke changes width along it or carries an ink
/// effect; none leaves the reader's constant-width line.
fn ink_outline(
    strokes: &[Vec<PagePoint>],
    widths: &[Vec<f32>],
    even: f32,
    force_outline: bool,
) -> Vec<Vec<PagePoint>> {
    if !force_outline && !varies(strokes, widths, even) {
        return Vec::new();
    }
    ink_points(strokes, widths, even)
        .iter()
        .map(|stroke| {
            ecclesia_ink::outline::outline(stroke)
                .into_iter()
                .map(|(x, y)| PagePoint { x, y })
                .collect()
        })
        .collect()
}

/// Converts a `0xRRGGBB` colour into normalized `[r, g, b]` components in `0.0..=1.0`.
fn rgb_from_hex(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

/// The annotations the model keeps on page `page` of `document`, in the page's order, the replies in comment threads
/// left out (they aren't on the page: [`page_replies`]). Other kinds are skipped, and stay in the file as they are.
///
/// # Errors
///
/// MuPDF can't load the page or read an annotation.
pub fn page_annotations(
    document: &Document,
    page: usize,
) -> ecclesia_mupdf::Result<Vec<Annotation>> {
    let mut found = read_page(document, page)?;
    found.retain(|annotation| !annotation.is_reply());
    Ok(found)
}

/// The replies in comment threads on page `page` of `document` (A.21), statuses among them, in the page's order.
///
/// # Errors
///
/// MuPDF can't load the page or read an annotation.
pub fn page_replies(document: &Document, page: usize) -> ecclesia_mupdf::Result<Vec<Annotation>> {
    let mut found = read_page(document, page)?;
    found.retain(Annotation::is_reply);
    Ok(found)
}

/// The annotations of the FDF file `bytes`, as they would read on `target`'s pages (A.24), replies among them; those
/// for pages `target` lacks, and kinds the model doesn't keep, are left out.
///
/// # Errors
///
/// `bytes` isn't an FDF file, `target` isn't a PDF, or MuPDF can't read them.
pub fn fdf_annotations(target: &Document, bytes: &[u8]) -> ecclesia_mupdf::Result<Vec<Annotation>> {
    let fdf = Document::from_bytes(bytes, "application/pdf")?;
    let holder = target.with_fdf_annotations(&fdf)?;
    let mut found = Vec::new();
    for page in 0..holder.page_count()? {
        found.extend(read_page(&holder, page)?);
    }
    Ok(found)
}

/// Every annotation the model keeps on page `page`, replies and all.
fn read_page(document: &Document, page: usize) -> ecclesia_mupdf::Result<Vec<Annotation>> {
    let loaded = document.load_page(page)?;
    let mut found = Vec::new();
    for annot in loaded.annots()? {
        if let Some(annotation) = Annotation::from_data(page, &annot.data()?) {
            found.push(annotation);
        }
    }
    Ok(found)
}

/// Every page's annotations of the document `mupdf`, replies in threads (A.21) among them, in page order, for the
/// annotation list (A.14). Runs at
/// background priority, taking the document's lock one page at a time so the pages on screen still draw, and can be
/// cancelled.
pub fn load_all(
    pool: &crate::render::RenderPool,
    mupdf: crate::document::SharedMupdf,
) -> crate::render::Job<Vec<Annotation>> {
    pool.submit(crate::render::Priority::Background, move |cookie| {
        let count = mupdf.lock().expect("document lock poisoned").page_count()?;
        let mut all = Vec::new();
        for page in 0..count {
            cookie.check()?;
            let document = mupdf.lock().expect("document lock poisoned");
            all.extend(read_page(&document, page)?);
        }
        Ok(all)
    })
}

/// Every page's text with its layout, in page order, to find annotations' text in another version (A.16). Runs at
/// background priority, taking the document's lock one page at a time, and can be cancelled.
pub fn load_text(
    pool: &crate::render::RenderPool,
    mupdf: crate::document::SharedMupdf,
) -> crate::render::Job<Vec<ecclesia_mupdf::TextLayout>> {
    pool.submit(crate::render::Priority::Background, move |cookie| {
        let count = mupdf.lock().expect("document lock poisoned").page_count()?;
        let mut pages = Vec::with_capacity(count);
        for page in 0..count {
            cookie.check()?;
            let document = mupdf.lock().expect("document lock poisoned");
            pages.push(document.load_page(page)?.text(Some(cookie))?.layout());
        }
        Ok(pages)
    })
}

/// Where an annotation is and how it looks, as the mini-map (R.17) marks it: read without the rest of the
/// annotation, so marking a whole document stays quick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    /// Its kind.
    pub kind: AnnotKind,
    /// Where it is, in page points.
    pub rect: PageRect,
    /// Its colour, `0xRRGGBB`, if it has one.
    pub color: Option<u32>,
}

/// The marks of page `page`'s annotations: every kind but links, pop-ups and form fields, which aren't the reader's
/// own marks.
///
/// # Errors
///
/// MuPDF can't load the page or read an annotation.
pub fn page_marks(document: &Document, page: usize) -> ecclesia_mupdf::Result<Vec<Mark>> {
    let loaded = document.load_page(page)?;
    let mut marks = Vec::new();
    for annot in loaded.annots()? {
        let kind = annot.kind()?;
        if matches!(kind, AnnotKind::Link | AnnotKind::Popup | AnnotKind::Widget) {
            continue;
        }
        let data = annot.data()?;
        marks.push(Mark {
            kind,
            rect: data.rect,
            color: rgb(&data.color).map(|[r, g, b]| {
                let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u32;
                (byte(r) << 16) | (byte(g) << 8) | byte(b)
            }),
        });
    }
    Ok(marks)
}

/// Seconds since 1970, now.
#[must_use]
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// A colour read from a PDF as RGB: gray spread to three, CMYK converted naively.
fn rgb(color: &[f32]) -> Option<[f32; 3]> {
    match *color {
        [gray] => Some([gray; 3]),
        [r, g, b] => Some([r, g, b]),
        [c, m, y, k] => Some([
            (1.0 - c) * (1.0 - k),
            (1.0 - m) * (1.0 - k),
            (1.0 - y) * (1.0 - k),
        ]),
        _ => None,
    }
}

fn ends_from_json(value: &Value) -> Option<[LineEnd; 2]> {
    let end = |value: &Value| {
        let name = value.as_str()?;
        LineEnd::ALL
            .into_iter()
            .find(|end| format!("{end:?}") == name)
    };
    match value.as_array()?.as_slice() {
        [start, finish] => Some([end(start)?, end(finish)?]),
        _ => None,
    }
}

fn text_style_from_json(value: &Value) -> Option<TextStyle> {
    let object = value.as_object()?;
    Some(TextStyle {
        font: Font::of(object.get("font")?.as_str()?),
        size: object.get("size")?.as_f64()? as f32,
        color: <[f32; 3]>::try_from(floats(object.get("color")?)?).ok()?,
        align: match object.get("align")?.as_str()? {
            "Center" => Align::Center,
            "Right" => Align::Right,
            _ => Align::Left,
        },
    })
}

fn quote_to_json(quote: &Quote) -> Value {
    json!({"prefix": quote.prefix, "exact": quote.exact, "suffix": quote.suffix, "start": quote.start})
}

fn quote_from_json(value: &Value) -> Option<Quote> {
    let object = value.as_object()?;
    let text = |key: &str| Some(object.get(key)?.as_str()?.to_owned());
    Some(Quote {
        prefix: text("prefix")?,
        exact: text("exact")?,
        suffix: text("suffix")?,
        start: usize::try_from(object.get("start")?.as_u64()?).ok()?,
    })
}

fn floats(value: &Value) -> Option<Vec<f32>> {
    value
        .as_array()?
        .iter()
        .map(|n| n.as_f64().map(|n| n as f32))
        .collect()
}

fn point_from_json(value: &Value) -> Option<PagePoint> {
    match floats(value)?[..] {
        [x, y] if x.is_finite() && y.is_finite() => Some(PagePoint { x, y }),
        _ => None,
    }
}

fn points_to_json(points: &[PagePoint]) -> Value {
    Value::Array(points.iter().map(|p| json!([p.x, p.y])).collect())
}

fn points_from_json(value: &Value) -> Option<Vec<PagePoint>> {
    value.as_array()?.iter().map(point_from_json).collect()
}

fn quad_to_json(q: &Quad) -> Value {
    json!([
        q.ul.x, q.ul.y, q.ur.x, q.ur.y, q.ll.x, q.ll.y, q.lr.x, q.lr.y
    ])
}

fn quads_from_json(value: &Value) -> Option<Vec<Quad>> {
    value
        .as_array()?
        .iter()
        .map(|quad| match floats(quad)?[..] {
            [a, b, c, d, e, f, g, h] => Some(Quad {
                ul: PagePoint { x: a, y: b },
                ur: PagePoint { x: c, y: d },
                ll: PagePoint { x: e, y: f },
                lr: PagePoint { x: g, y: h },
            }),
            _ => None,
        })
        .collect()
}

fn rect_from_json(value: &Value) -> Option<PageRect> {
    match floats(value)?[..] {
        [x0, y0, x1, y1] => Some(PageRect { x0, y0, x1, y1 }),
        _ => None,
    }
}

#[cfg(test)]
mod block_highlight_tests {
    use super::*;

    #[test]
    fn block_highlight_shape_roundtrips_through_private_and_log_json() {
        let rect = PageRect {
            x0: 20.0,
            y0: 40.0,
            x1: 220.0,
            y1: 140.0,
        };
        for kind in BlockHighlightShape::ALL {
            assert_eq!(BlockHighlightShape::from_name(kind.name()), Some(kind));
            let (shape, cloud) = kind.into_shape(rect);
            let mut annot = Annotation::new(
                1,
                shape,
                Style {
                    color: None,
                    opacity: 0.45,
                    width: 0.0,
                },
                "Ada",
            );
            annot.fill = Some([1.0, 0.85, 0.0]);
            annot.multiply = true;
            annot.cloud = cloud;
            annot.block_highlight = Some(kind);

            assert!(annot.is_highlight_popup_target());

            let data = annot.to_data();
            let from_data = Annotation::from_data(1, &data).expect("modelled");
            assert_eq!(from_data.block_highlight, Some(kind));
            assert_eq!(from_data.cloud, cloud);
            assert_eq!(from_data.fill, Some([1.0, 0.85, 0.0]));
            assert!(from_data.multiply);

            let from_json = Annotation::from_json(&annot.to_json()).expect("json roundtrip");
            assert_eq!(from_json.block_highlight, Some(kind));
            assert_eq!(from_json, annot);
        }
        assert_eq!(BlockHighlightShape::from_name("unknown"), None);

        let plain_square = Annotation::new(
            0,
            Shape::Boxed(Boxed::Square, rect),
            Style::default(),
            "Ada",
        );
        assert!(!plain_square.is_highlight_popup_target());

        let markup = Annotation::new(
            0,
            Shape::Markup(Markup::Highlight, Vec::new()),
            Style::default(),
            "Ada",
        );
        assert!(markup.is_highlight_popup_target());
    }

    #[test]
    fn rounded_rect_points_stay_inside_normalized_rect() {
        let rect = PageRect {
            x0: 200.0,
            y0: 140.0,
            x1: 40.0,
            y1: 60.0,
        };
        let points = BlockHighlightShape::rounded_rect_points(rect);
        assert_eq!(points.len(), 32);
        let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in &points {
            assert!((40.0..=200.0).contains(&p.x), "x out of bounds: {}", p.x);
            assert!((60.0..=140.0).contains(&p.y), "y out of bounds: {}", p.y);
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        assert!((min_x - 40.0).abs() < 1e-4);
        assert!((max_x - 200.0).abs() < 1e-4);
        assert!((min_y - 60.0).abs() < 1e-4);
        assert!((max_y - 140.0).abs() < 1e-4);
    }

    #[test]
    fn ink_effect_roundtrips_and_forces_outline_for_constant_width_strokes() {
        let stroke = vec![
            PagePoint { x: 10.0, y: 20.0 },
            PagePoint { x: 60.0, y: 40.0 },
            PagePoint { x: 110.0, y: 70.0 },
        ];
        let mut solid = Annotation::new(
            0,
            Shape::Ink(vec![stroke.clone()]),
            Style {
                color: Some([0.2, 0.3, 0.8]),
                opacity: 1.0,
                width: 2.0,
            },
            "Ada",
        );
        solid.widths = vec![vec![2.0, 2.0, 2.0]];
        let solid_data = solid.to_data();
        assert!(
            solid_data.outline.is_empty(),
            "even solid stroke uses MuPDF line"
        );
        assert!(solid_data.ink_effect_stops.is_empty());
        assert!(!solid_data.ink_effect_sparkles);
        assert_eq!(solid_data.app_data, "");

        let mut effect = solid.clone();
        effect.ink_effect = Some("cosmic_nebula".to_owned());
        let effect_data = effect.to_data();
        assert_eq!(
            effect_data.outline.len(),
            1,
            "even-width effect stroke forces outline generation"
        );
        assert!(!effect_data.outline[0].is_empty());
        assert_eq!(
            effect_data.ink_effect_stops.len(),
            InkEffect::CosmicNebula.gradient_stops().len()
        );
        assert!(effect_data.ink_effect_sparkles);

        let from_data = Annotation::from_data(0, &effect_data).expect("modelled");
        assert_eq!(from_data.ink_effect.as_deref(), Some("cosmic_nebula"));

        let encoded = effect.to_json();
        let from_json = Annotation::from_json(&encoded).expect("json roundtrip");
        assert_eq!(from_json.ink_effect.as_deref(), Some("cosmic_nebula"));
        assert_eq!(from_json, effect);

        let mut legacy = encoded;
        legacy
            .as_object_mut()
            .expect("json object")
            .remove("ink_effect");
        let decoded_legacy = Annotation::from_json(&legacy).expect("legacy json");
        assert_eq!(decoded_legacy.ink_effect, None);

        let mut explicit_solid = solid;
        explicit_solid.ink_effect = Some("solid".to_owned());
        assert_eq!(explicit_solid.to_data().app_data, "");
        assert!(
            explicit_solid
                .to_json()
                .as_object()
                .expect("json object")
                .get("ink_effect")
                .is_none()
        );
    }
}

#[cfg(test)]
mod tests;
