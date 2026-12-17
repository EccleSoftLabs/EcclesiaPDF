//! Shapes drawn on a page: lines and arrows (A.8), with an ending at each end (`/LE`); rectangles and ellipses (A.9),
//! with a fill (`/IC`); and polygons, polylines, clouds, regular polygons and stars (A.10). Lines and boxes are
//! dragged from where the button went down to where it came up; polygons, polylines and clouds are clicked corner by
//! corner and finished with a double-click. Each has its border's width and dash pattern (`/BS`); a closed one can
//! have a cloudy border (`/BE`). Shift snaps a line to steps of 15° and makes a box square, as Acrobat does. MuPDF
//! draws them into their appearances, so they look the same in every reader.

use std::fmt;

use ecclesia_core::annot::{Annotation, Boxed, LineEnd, Path, Shape, Style, now};
use ecclesia_core::edit::Change;
use ecclesia_mupdf::{PagePoint, PageRect};
use serde_json::Value;

use super::markup::{color, floats, opacity};
use super::polygons;

/// What the drawing tool draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A plain line.
    Line,
    /// A line with an open arrowhead at its end.
    Arrow,
    /// A line with open arrowheads at both ends.
    DoubleArrow,
    /// A right-angled elbow connector with plain ends.
    ElbowLine,
    /// A right-angled elbow connector with an open arrowhead at its end.
    ElbowArrow,
    /// A right-angled elbow connector with open arrowheads at both ends.
    ElbowDoubleArrow,
    /// A rectangle (`/Square`).
    Rectangle,
    /// An ellipse (`/Circle`).
    Ellipse,
    /// A horizontally skewed parallelogram dragged out like a box (a `/Polygon`).
    Parallelogram,
    /// An upright isosceles triangle dragged out like a box (a `/Polygon`).
    Triangle,
    /// A diamond (rhombus) dragged out like a box (a `/Polygon`).
    Diamond,
    /// A first-quadrant 2D coordinate graph with axes and tick marks.
    Graph2DQuad1,
    /// A four-quadrant 2D coordinate graph with double-headed axes and symmetric ticks.
    Graph2DQuad4,
    /// A 3D coordinate triad with X, Y and Z axes meeting at an isometric origin.
    Graph3D,
    /// A regular polygon of this many sides, dragged out like a box (a `/Polygon`).
    Regular(u8),
    /// A star of this many points, dragged out like a box (a `/Polygon`).
    Star(u8),
    /// A polygon, clicked corner by corner.
    Polygon,
    /// A polyline, clicked point by point (`/PolyLine`).
    PolyLine,
    /// A polygon with a cloudy border, clicked corner by corner.
    Cloud,
}

impl Kind {
    /// The kinds named by a word alone.
    const NAMED: [Self; 17] = [
        Self::Line,
        Self::Arrow,
        Self::DoubleArrow,
        Self::ElbowLine,
        Self::ElbowArrow,
        Self::ElbowDoubleArrow,
        Self::Rectangle,
        Self::Ellipse,
        Self::Parallelogram,
        Self::Triangle,
        Self::Diamond,
        Self::Graph2DQuad1,
        Self::Graph2DQuad4,
        Self::Graph3D,
        Self::Polygon,
        Self::PolyLine,
        Self::Cloud,
    ];

    fn word(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Arrow => "arrow",
            Self::DoubleArrow => "double_arrow",
            Self::ElbowLine => "elbow_line",
            Self::ElbowArrow => "elbow_arrow",
            Self::ElbowDoubleArrow => "elbow_double_arrow",
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
            Self::Parallelogram => "parallelogram",
            Self::Triangle => "triangle",
            Self::Diamond => "diamond",
            Self::Graph2DQuad1 => "graph_2d_quad1",
            Self::Graph2DQuad4 => "graph_2d_quad4",
            Self::Graph3D => "graph_3d",
            Self::Regular(_) => "regular",
            Self::Star(_) => "star",
            Self::Polygon => "polygon",
            Self::PolyLine => "polyline",
            Self::Cloud => "cloud",
        }
    }

    /// The kind named `name`, as [`Display`](fmt::Display) writes it: a word, and for a regular polygon or a star its
    /// count after a colon (`star:5`).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        if let Some((word, count)) = name.split_once(':') {
            let count = count.parse().ok().filter(|n| polygons::SIDES.contains(n))?;
            return match word {
                "regular" => Some(Self::Regular(count)),
                "star" => Some(Self::Star(count)),
                _ => None,
            };
        }
        Self::NAMED.into_iter().find(|kind| kind.word() == name)
    }

    /// How a new one starts and ends.
    #[must_use]
    pub fn ends(self) -> [LineEnd; 2] {
        match self {
            Self::Arrow | Self::ElbowArrow => [LineEnd::None, LineEnd::OpenArrow],
            Self::DoubleArrow | Self::ElbowDoubleArrow => [LineEnd::OpenArrow, LineEnd::OpenArrow],
            _ => [LineEnd::None; 2],
        }
    }

    /// Whether it is dragged out as a box, from one corner to the other.
    #[must_use]
    pub fn is_box(self) -> bool {
        matches!(
            self,
            Self::Rectangle
                | Self::Ellipse
                | Self::Regular(_)
                | Self::Star(_)
                | Self::Parallelogram
                | Self::Triangle
                | Self::Diamond
                | Self::Graph2DQuad1
                | Self::Graph2DQuad4
                | Self::Graph3D
        )
    }

    /// Whether it is clicked point by point rather than dragged.
    #[must_use]
    pub fn is_clicked(self) -> bool {
        matches!(self, Self::Polygon | Self::PolyLine | Self::Cloud)
    }

    /// Whether it encloses an area, so can be filled and given a cloudy border.
    #[must_use]
    pub fn is_closed(self) -> bool {
        !self.has_ends() && !self.is_graph()
    }

    /// Whether it has two ends, each of which can take an ending.
    #[must_use]
    pub fn has_ends(self) -> bool {
        matches!(
            self,
            Self::Line
                | Self::Arrow
                | Self::DoubleArrow
                | Self::ElbowLine
                | Self::ElbowArrow
                | Self::ElbowDoubleArrow
                | Self::PolyLine
        )
    }

    /// Whether it is a multi-axis coordinate graph.
    #[must_use]
    pub fn is_graph(self) -> bool {
        matches!(
            self,
            Self::Graph2DQuad1 | Self::Graph2DQuad4 | Self::Graph3D
        )
    }

    /// Whether it is a right-angled elbow connector.
    #[must_use]
    pub fn is_elbow(self) -> bool {
        matches!(
            self,
            Self::ElbowLine | Self::ElbowArrow | Self::ElbowDoubleArrow
        )
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Regular(count) | Self::Star(count) => write!(f, "{}:{count}", self.word()),
            _ => f.write_str(self.word()),
        }
    }
}

/// The endings a line offers at each end, none first: the plan's six and none.
pub const ENDS: [LineEnd; 7] = [
    LineEnd::None,
    LineEnd::OpenArrow,
    LineEnd::ClosedArrow,
    LineEnd::Circle,
    LineEnd::Square,
    LineEnd::Diamond,
    LineEnd::Slash,
];

/// A new shape's width, in points.
pub const WIDTH: f32 = 2.0;

/// The widths the inspector offers, in points.
pub const WIDTHS: [f32; 3] = [1.0, 2.0, 4.0];

/// The shortest line a drag makes, and the narrowest box, in points: anything smaller is a click, not a shape.
pub const MIN_LENGTH: f32 = 3.0;

/// Shift snaps a line's angle to multiples of this, in degrees.
const SNAP_DEGREES: f32 = 15.0;

/// The straight sides an ellipse is drawn with while it is dragged out.
const ELLIPSE_SIDES: usize = 48;

/// A cloud's bulges (`/BE /I`), from 0 to 2: Acrobat's.
pub const CLOUD_INTENSITY: f32 = 1.0;

/// Points of a clicked shape closer than this, in points, are one point: a double-click puts its point down twice.
const SAME_POINT: f32 = 0.5;

/// How a border is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dash {
    /// Unbroken.
    Solid,
    /// Dashes of 6 points with gaps of 4.
    Dashed,
    /// Dots of 2 points with gaps of 2.
    Dotted,
}

impl Dash {
    /// Every style, solid first.
    pub const ALL: [Self; 3] = [Self::Solid, Self::Dashed, Self::Dotted];

    /// Its dash pattern, dash and gap lengths in points (`/BS /D`); empty for solid.
    #[must_use]
    pub fn pattern(self) -> &'static [f32] {
        match self {
            Self::Solid => &[],
            Self::Dashed => &[6.0, 4.0],
            Self::Dotted => &[2.0, 2.0],
        }
    }

    /// The style closest to `pattern`: another app's pattern is shown as dashed.
    #[must_use]
    pub fn of(pattern: &[f32]) -> Self {
        Self::ALL
            .into_iter()
            .find(|dash| dash.pattern() == pattern)
            .unwrap_or(Self::Dashed)
    }
}

/// The fills a closed shape offers, none first: white and three light tints that keep dark text on them readable.
pub const FILLS: [Option<[f32; 3]>; 5] = [
    None,
    Some([1.0, 1.0, 1.0]),
    Some([1.0, 0.96, 0.62]),
    Some([0.78, 0.89, 1.0]),
    Some([1.0, 0.84, 0.84]),
];

/// A shape's border and fill, as the inspector shows them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// The border's width, in points.
    pub width: f32,
    /// How the border is drawn.
    pub dash: Dash,
    /// A closed shape's fill; `None` for none, and for a line.
    pub fill: Option<[f32; 3]>,
    /// Whether a closed shape's border is cloudy.
    pub cloud: bool,
}

/// What `annotation` is, when it is a shape: a line with an arrowhead is an arrow, a polygon with a cloudy border a
/// cloud. A regular polygon or a star, once drawn, is a polygon.
#[must_use]
pub fn kind_of(annotation: &Annotation) -> Option<Kind> {
    match annotation.shape {
        Shape::Line(..) if is_arrow(annotation) => Some(Kind::Arrow),
        Shape::Line(..) => Some(Kind::Line),
        Shape::Boxed(Boxed::Square, _) => Some(Kind::Rectangle),
        Shape::Boxed(Boxed::Circle, _) => Some(Kind::Ellipse),
        Shape::Path(Path::Polygon, _) if annotation.cloud.is_some() => Some(Kind::Cloud),
        Shape::Path(Path::Polygon, _) => Some(Kind::Polygon),
        Shape::Path(Path::PolyLine, _) => Some(Kind::PolyLine),
        _ => None,
    }
}

/// The shape `annotation`'s border and fill; `None` when it isn't a shape.
#[must_use]
pub fn look_of(annotation: &Annotation) -> Option<Look> {
    kind_of(annotation).map(|_| Look {
        width: annotation.style.width,
        dash: Dash::of(&annotation.dash),
        fill: annotation.fill,
        cloud: annotation.cloud.is_some(),
    })
}

/// `to`, moved round `from` to the nearest multiple of 15°, at the same distance from it.
#[must_use]
pub fn snap(from: PagePoint, to: PagePoint) -> PagePoint {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let length = dx.hypot(dy);
    if length == 0.0 {
        return to;
    }
    let step = SNAP_DEGREES.to_radians();
    let angle = (dy.atan2(dx) / step).round() * step;
    PagePoint {
        x: from.x + length * angle.cos(),
        y: from.y + length * angle.sin(),
    }
}

/// `to`, moved so the box from `from` to it is a square: its longer side wins, each side keeping its direction.
#[must_use]
pub fn square(from: PagePoint, to: PagePoint) -> PagePoint {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let side = dx.abs().max(dy.abs());
    PagePoint {
        x: from.x + side.copysign(dx),
        y: from.y + side.copysign(dy),
    }
}

/// Where a drag of `kind` from `from` ends with the mouse at `to` while Shift is down: a line snapped to 15°, a box
/// made square.
#[must_use]
pub fn constrain(kind: Kind, from: PagePoint, to: PagePoint) -> PagePoint {
    if kind.is_box() {
        square(from, to)
    } else {
        snap(from, to)
    }
}

/// Whether a drag of `kind` from `from` to `to` draws one: a line at least [`MIN_LENGTH`] long, a box at least that
/// wide and high. A smaller drag is a slip of the hand.
#[must_use]
pub fn big_enough(kind: Kind, from: PagePoint, to: PagePoint) -> bool {
    if kind.is_box() {
        (to.x - from.x).abs() >= MIN_LENGTH && (to.y - from.y).abs() >= MIN_LENGTH
    } else {
        length(from, to) >= MIN_LENGTH
    }
}

/// Snaps `point` to the nearest grid intersection spaced by `step` points. Returns `point`
/// unchanged when `step` is not positive and finite.
#[must_use]
pub fn snap_point(point: PagePoint, step: f32) -> PagePoint {
    if !step.is_finite() || step <= 0.0 {
        return point;
    }
    PagePoint {
        x: (point.x / step).round() * step,
        y: (point.y / step).round() * step,
    }
}

/// The box with corners `a` and `b`.
#[must_use]
pub fn rect_between(a: PagePoint, b: PagePoint) -> PageRect {
    PageRect {
        x0: a.x.min(b.x),
        y0: a.y.min(b.y),
        x1: a.x.max(b.x),
        y1: a.y.max(b.y),
    }
}

/// The four corners of a 20%-skewed parallelogram inside `rect`.
fn parallelogram_vertices(rect: PageRect) -> Vec<PagePoint> {
    let skew = (rect.x1 - rect.x0) * 0.2;
    vec![
        PagePoint {
            x: rect.x0 + skew,
            y: rect.y0,
        },
        PagePoint {
            x: rect.x1,
            y: rect.y0,
        },
        PagePoint {
            x: rect.x1 - skew,
            y: rect.y1,
        },
        PagePoint {
            x: rect.x0,
            y: rect.y1,
        },
    ]
}

/// The three corners of an upright isosceles triangle inside `rect`.
fn triangle_vertices(rect: PageRect) -> Vec<PagePoint> {
    vec![
        PagePoint {
            x: (rect.x0 + rect.x1) / 2.0,
            y: rect.y0,
        },
        PagePoint {
            x: rect.x1,
            y: rect.y1,
        },
        PagePoint {
            x: rect.x0,
            y: rect.y1,
        },
    ]
}

/// The four corners of a diamond (rhombus) inscribed in `rect`.
fn diamond_vertices(rect: PageRect) -> Vec<PagePoint> {
    let cx = (rect.x0 + rect.x1) / 2.0;
    let cy = (rect.y0 + rect.y1) / 2.0;
    vec![
        PagePoint { x: cx, y: rect.y0 },
        PagePoint { x: rect.x1, y: cy },
        PagePoint { x: cx, y: rect.y1 },
        PagePoint { x: rect.x0, y: cy },
    ]
}

/// The outline of a `kind` dragged from `from` to `to`, in page points, for the preview: a line's two points, an
/// elbow's three points, or a closed shape's ring. Multi-axis graphs return their primary axis points as a fallback;
/// prefer [`preview_strokes`] when rendering full previews.
#[must_use]
pub fn outline(kind: Kind, from: PagePoint, to: PagePoint) -> Vec<PagePoint> {
    let rect = rect_between(from, to);
    let point = |x, y| PagePoint { x, y };
    let closed = |mut points: Vec<PagePoint>| {
        points.extend(points.first().copied());
        points
    };
    match kind {
        Kind::Line
        | Kind::Arrow
        | Kind::DoubleArrow
        | Kind::Polygon
        | Kind::PolyLine
        | Kind::Cloud => vec![from, to],
        Kind::ElbowLine | Kind::ElbowArrow | Kind::ElbowDoubleArrow => {
            vec![from, point(to.x, from.y), to]
        }
        Kind::Regular(sides) => closed(polygons::regular(rect, sides)),
        Kind::Star(points) => closed(polygons::star(rect, points)),
        Kind::Parallelogram => closed(parallelogram_vertices(rect)),
        Kind::Triangle => closed(triangle_vertices(rect)),
        Kind::Diamond => closed(diamond_vertices(rect)),
        Kind::Graph2DQuad1 => vec![
            point(rect.x0, rect.y0),
            point(rect.x0, rect.y1),
            point(rect.x1, rect.y1),
        ],
        Kind::Graph2DQuad4 => {
            let cx = (rect.x0 + rect.x1) / 2.0;
            vec![point(cx, rect.y1), point(cx, rect.y0)]
        }
        Kind::Graph3D => {
            let ox = rect.x0 + (rect.x1 - rect.x0) * 0.36;
            let oy = rect.y0 + (rect.y1 - rect.y0) * 0.62;
            vec![point(ox, rect.y0), point(ox, oy), point(rect.x1, oy)]
        }
        Kind::Rectangle => vec![
            point(rect.x0, rect.y0),
            point(rect.x1, rect.y0),
            point(rect.x1, rect.y1),
            point(rect.x0, rect.y1),
            point(rect.x0, rect.y0),
        ],
        Kind::Ellipse => {
            let (cx, cy) = ((rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0);
            let (rx, ry) = ((rect.x1 - rect.x0) / 2.0, (rect.y1 - rect.y0) / 2.0);
            (0..=ELLIPSE_SIDES)
                .map(|i| {
                    let angle = std::f32::consts::TAU * i as f32 / ELLIPSE_SIDES as f32;
                    point(cx + rx * angle.cos(), cy + ry * angle.sin())
                })
                .collect()
        }
    }
}

/// All preview strokes and per-stroke line endings for `kind` dragged from `from` to `to`, in page
/// points. Multi-axis coordinate graphs emit one entry per axis and tick mark; every other kind
/// emits a single entry matching [`outline`] and [`Kind::ends`].
#[must_use]
pub fn preview_strokes(
    kind: Kind,
    from: PagePoint,
    to: PagePoint,
) -> Vec<(Vec<PagePoint>, [LineEnd; 2])> {
    let rect = rect_between(from, to);
    let w = rect.x1 - rect.x0;
    let h = rect.y1 - rect.y0;
    let tick = w.min(h) * 0.035;
    let point = |x, y| PagePoint { x, y };
    let plain = [LineEnd::None; 2];
    let arrow = [LineEnd::None, LineEnd::OpenArrow];
    let both = [LineEnd::OpenArrow, LineEnd::OpenArrow];
    match kind {
        Kind::Graph2DQuad1 => {
            let mut strokes = Vec::with_capacity(8);
            strokes.push((
                vec![point(rect.x0, rect.y1), point(rect.x0, rect.y0)],
                arrow,
            ));
            strokes.push((
                vec![point(rect.x0, rect.y1), point(rect.x1, rect.y1)],
                arrow,
            ));
            for step in [0.25_f32, 0.50, 0.75] {
                let y = rect.y1 - h * step;
                strokes.push((
                    vec![point(rect.x0 - tick, y), point(rect.x0 + tick, y)],
                    plain,
                ));
            }
            for step in [0.25_f32, 0.50, 0.75] {
                let x = rect.x0 + w * step;
                strokes.push((
                    vec![point(x, rect.y1 - tick), point(x, rect.y1 + tick)],
                    plain,
                ));
            }
            strokes
        }
        Kind::Graph2DQuad4 => {
            let cx = (rect.x0 + rect.x1) / 2.0;
            let cy = (rect.y0 + rect.y1) / 2.0;
            let mut strokes = Vec::with_capacity(10);
            strokes.push((vec![point(cx, rect.y1), point(cx, rect.y0)], both));
            strokes.push((vec![point(rect.x0, cy), point(rect.x1, cy)], both));
            for off in [-0.34_f32, -0.17, 0.17, 0.34] {
                let y = cy + h * off;
                strokes.push((vec![point(cx - tick, y), point(cx + tick, y)], plain));
            }
            for off in [-0.34_f32, -0.17, 0.17, 0.34] {
                let x = cx + w * off;
                strokes.push((vec![point(x, cy - tick), point(x, cy + tick)], plain));
            }
            strokes
        }
        Kind::Graph3D => {
            let ox = rect.x0 + w * 0.36;
            let oy = rect.y0 + h * 0.62;
            vec![
                (vec![point(ox, oy), point(ox, rect.y0)], arrow),
                (vec![point(ox, oy), point(rect.x1, oy)], arrow),
                (vec![point(ox, oy), point(rect.x0, rect.y1)], arrow),
            ]
        }
        _ => vec![(outline(kind, from, to), kind.ends())],
    }
}

/// A new `kind` on page `page` dragged from `from` to `to`, `WIDTH` wide in `style`'s colour and opacity; `None` when
/// a line is shorter than [`MIN_LENGTH`] or a box narrower or lower, and for kinds that are clicked or emit multiple
/// annotations (use [`draw_all`] for coordinate graphs).
#[must_use]
pub fn draw(
    page: usize,
    from: PagePoint,
    to: PagePoint,
    kind: Kind,
    style: Style,
    author: &str,
) -> Option<Annotation> {
    if !big_enough(kind, from, to) {
        return None;
    }
    let rect = rect_between(from, to);
    let shape = match kind {
        Kind::Line | Kind::Arrow | Kind::DoubleArrow => Shape::Line(from, to),
        Kind::ElbowLine | Kind::ElbowArrow | Kind::ElbowDoubleArrow => Shape::Path(
            Path::PolyLine,
            vec![from, PagePoint { x: to.x, y: from.y }, to],
        ),
        Kind::Rectangle => Shape::Boxed(Boxed::Square, rect),
        Kind::Ellipse => Shape::Boxed(Boxed::Circle, rect),
        Kind::Parallelogram => Shape::Path(Path::Polygon, parallelogram_vertices(rect)),
        Kind::Triangle => Shape::Path(Path::Polygon, triangle_vertices(rect)),
        Kind::Diamond => Shape::Path(Path::Polygon, diamond_vertices(rect)),
        Kind::Regular(sides) => Shape::Path(Path::Polygon, polygons::regular(rect, sides)),
        Kind::Star(points) => Shape::Path(Path::Polygon, polygons::star(rect, points)),
        Kind::Graph2DQuad1
        | Kind::Graph2DQuad4
        | Kind::Graph3D
        | Kind::Polygon
        | Kind::PolyLine
        | Kind::Cloud => return None,
    };
    Some(made(page, shape, kind, style, author))
}

/// Creates all annotations produced by dragging `kind` from `from` to `to` on `page`.
/// Coordinate graphs emit one `Shape::Line` annotation per axis and tick stroke with its exact
/// endings; every other dragged kind returns the single annotation from [`draw`].
#[must_use]
pub fn draw_all(
    page: usize,
    from: PagePoint,
    to: PagePoint,
    kind: Kind,
    style: Style,
    author: &str,
) -> Vec<Annotation> {
    if !kind.is_graph() {
        return draw(page, from, to, kind, style, author)
            .into_iter()
            .collect();
    }
    if !big_enough(kind, from, to) {
        return Vec::new();
    }
    let line_style = Style {
        width: WIDTH,
        ..style
    };
    preview_strokes(kind, from, to)
        .into_iter()
        .filter_map(|(pts, ends)| match pts[..] {
            [a, b] => {
                let mut annot = Annotation::new(page, Shape::Line(a, b), line_style, author);
                annot.ends = ends;
                Some(annot)
            }
            _ => None,
        })
        .collect()
}

/// Whether the clicked `points` make a `kind`: a polyline needs two points, a polygon or a cloud three, after a
/// double-click's repeated point is dropped, spread at least [`MIN_LENGTH`] across.
#[must_use]
pub fn enough(kind: Kind, points: &[PagePoint]) -> bool {
    let points = polygons::deduped(points, SAME_POINT);
    let needed = if kind == Kind::PolyLine { 2 } else { 3 };
    kind.is_clicked()
        && points.len() >= needed
        && polygons::bounds(&points).is_some_and(|b| (b.x1 - b.x0).max(b.y1 - b.y0) >= MIN_LENGTH)
}

/// A new `kind` on page `page` through the clicked `points`, as [`draw`] makes one; `None` when they are not
/// [`enough`]. A cloud is a polygon with a cloudy border.
#[must_use]
pub fn trace(
    page: usize,
    points: &[PagePoint],
    kind: Kind,
    style: Style,
    author: &str,
) -> Option<Annotation> {
    if !enough(kind, points) {
        return None;
    }
    let points = polygons::deduped(points, SAME_POINT);
    let path = if kind == Kind::PolyLine {
        Path::PolyLine
    } else {
        Path::Polygon
    };
    let mut traced = made(page, Shape::Path(path, points), kind, style, author);
    if kind == Kind::Cloud {
        traced.cloud = Some(CLOUD_INTENSITY);
    }
    Some(traced)
}

/// A new `kind` shaped `shape`, `WIDTH` wide in `style`'s colour and opacity, with the kind's ends.
fn made(page: usize, shape: Shape, kind: Kind, style: Style, author: &str) -> Annotation {
    let mut drawn = Annotation::new(
        page,
        shape,
        Style {
            width: WIDTH,
            ..style
        },
        author,
    );
    drawn.ends = kind.ends();
    drawn
}

/// Whether `annotation` is a line.
#[must_use]
pub fn is_line(annotation: &Annotation) -> bool {
    matches!(annotation.shape, Shape::Line(..))
}

/// Whether the line `annotation` has an arrowhead at either end, so is called an arrow.
#[must_use]
pub fn is_arrow(annotation: &Annotation) -> bool {
    is_line(annotation)
        && annotation.ends.iter().any(|end| {
            matches!(
                end,
                LineEnd::OpenArrow
                    | LineEnd::ClosedArrow
                    | LineEnd::ROpenArrow
                    | LineEnd::RClosedArrow
            )
        })
}

/// `annotation` changed by `edit` and stamped now, as one change; none when `edit` changed nothing.
pub(super) fn changed(
    annotation: &Annotation,
    edit: impl FnOnce(&mut Annotation),
) -> Option<Change> {
    let mut new = annotation.clone();
    edit(&mut new);
    (new != *annotation).then(|| {
        new.modified = now();
        Change::UpdateAnnotation(new)
    })
}

/// The change that gives the line or polyline `annotation` the endings `ends`, start first; none when it has them
/// already, or has no ends.
#[must_use]
pub fn set_ends(annotation: &Annotation, ends: [LineEnd; 2]) -> Option<Change> {
    if !kind_of(annotation)?.has_ends() {
        return None;
    }
    changed(annotation, |line| line.ends = ends)
}

/// The change that draws the shape `annotation`'s border `width` points wide; none when it is already, or isn't a
/// shape.
#[must_use]
pub fn set_width(annotation: &Annotation, width: f32) -> Option<Change> {
    kind_of(annotation)?;
    changed(annotation, |shape| shape.style.width = width)
}

/// The change that draws the shape `annotation`'s border `dash`; none when it is already, or isn't a shape.
#[must_use]
pub fn set_dash(annotation: &Annotation, dash: Dash) -> Option<Change> {
    kind_of(annotation)?;
    changed(annotation, |shape| shape.dash = dash.pattern().to_vec())
}

/// The change that fills the closed shape `annotation` with `fill` (`None`: empties it); none when it already is,
/// or encloses nothing.
#[must_use]
pub fn set_fill(annotation: &Annotation, fill: Option<[f32; 3]>) -> Option<Change> {
    if !kind_of(annotation)?.is_closed() {
        return None;
    }
    changed(annotation, |boxed| boxed.fill = fill)
}

/// The change that makes the closed shape `annotation`'s border cloudy, or plain; none when it already is, or
/// encloses nothing. Another app's intensity is kept while it stays cloudy.
#[must_use]
pub fn set_cloud(annotation: &Annotation, on: bool) -> Option<Change> {
    if !kind_of(annotation)?.is_closed() {
        return None;
    }
    changed(annotation, |shape| {
        shape.cloud = on.then(|| annotation.cloud.unwrap_or(CLOUD_INTENSITY));
    })
}

/// Whether a click at `point` is on the shape `annotation`, within `slop` points: on a line, on a border, or
/// anywhere inside a filled shape. `false` for anything else.
#[must_use]
pub fn hits(annotation: &Annotation, point: PagePoint, slop: f32) -> bool {
    // The whole width, not half: a thin border is hard to hit.
    let reach = slop + annotation.style.width;
    match annotation.shape {
        Shape::Line(from, to) => distance(from, to, point) <= reach,
        Shape::Path(path, ref points) => {
            let closed = path == Path::Polygon;
            polygons::distance(points, closed, point) <= reach
                || (closed && annotation.fill.is_some() && polygons::inside(points, point))
        }
        Shape::Boxed(Boxed::Square, rect) => {
            let inside =
                (rect.x0..=rect.x1).contains(&point.x) && (rect.y0..=rect.y1).contains(&point.y);
            let near = (rect.x0 - reach..=rect.x1 + reach).contains(&point.x)
                && (rect.y0 - reach..=rect.y1 + reach).contains(&point.y);
            let edge = [
                point.x - rect.x0,
                rect.x1 - point.x,
                point.y - rect.y0,
                rect.y1 - point.y,
            ]
            .into_iter()
            .any(|gap| gap.abs() <= reach);
            near && ((inside && annotation.fill.is_some()) || edge)
        }
        Shape::Boxed(Boxed::Circle, rect) => {
            let (rx, ry) = ((rect.x1 - rect.x0) / 2.0, (rect.y1 - rect.y0) / 2.0);
            if rx <= 0.0 || ry <= 0.0 {
                return false;
            }
            let (dx, dy) = (
                point.x - (rect.x0 + rect.x1) / 2.0,
                point.y - (rect.y0 + rect.y1) / 2.0,
            );
            // How far out along its ray the point is, 1 on the outline; the gap scaled by the nearer radius.
            let along = (dx / rx).hypot(dy / ry);
            (along <= 1.0 && annotation.fill.is_some()) || (along - 1.0).abs() * rx.min(ry) <= reach
        }
        _ => false,
    }
}

/// How far `point` is from the line from `from` to `to`, in points.
#[must_use]
pub fn distance(from: PagePoint, to: PagePoint, point: PagePoint) -> f32 {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let squared = dx * dx + dy * dy;
    let along = if squared == 0.0 {
        0.0
    } else {
        (((point.x - from.x) * dx + (point.y - from.y) * dy) / squared).clamp(0.0, 1.0)
    };
    length(
        PagePoint {
            x: from.x + along * dx,
            y: from.y + along * dy,
        },
        point,
    )
}

fn length(a: PagePoint, b: PagePoint) -> f32 {
    (b.x - a.x).hypot(b.y - a.y)
}

/// A shape the page canvas drew (its `pageDraw` event).
#[derive(Debug, Clone, PartialEq)]
pub struct Drawn {
    /// The page, counting from zero.
    pub page: usize,
    /// What was drawn.
    pub kind: Kind,
    /// Its points, in page points: where a drag started and where it ended, or each point clicked.
    pub points: Vec<PagePoint>,
    /// RGB from 0 to 1.
    pub color: [f32; 3],
    /// From 0 to 1.
    pub opacity: f32,
}

impl Drawn {
    /// The shape in `value`, the event's data: `{page, kind, points: [[x, y]], color: [r, g, b], opacity}`. `None`
    /// when the page, kind or colour is missing or a point doesn't parse.
    #[must_use]
    pub fn parse(value: &Value) -> Option<Self> {
        let page = usize::try_from(value.get("page")?.as_u64()?).ok()?;
        let kind = Kind::parse(value.get("kind")?.as_str()?)?;
        let points = value
            .get("points")?
            .as_array()?
            .iter()
            .map(|point| match floats(point)?[..] {
                [x, y] => Some(PagePoint { x, y }),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            page,
            kind,
            points,
            color: color(value.get("color")?)?,
            opacity: opacity(value),
        })
    }

    /// The annotation it makes, by `author`; `None` when it has too few points, is too small, or
    /// is a multi-annotation coordinate graph (use [`Drawn::annotations`] instead).
    #[must_use]
    pub fn annotation(&self, author: &str) -> Option<Annotation> {
        let style = Style {
            color: Some(self.color),
            opacity: self.opacity,
            ..Style::default()
        };
        if self.kind.is_clicked() {
            return trace(self.page, &self.points, self.kind, style, author);
        }
        match self.points[..] {
            [from, to] => draw(self.page, from, to, self.kind, style, author),
            _ => None,
        }
    }

    /// All annotations produced by this drawn shape, by `author`. Coordinate graphs emit one line
    /// annotation per axis and tick stroke; every other kind yields at most one annotation.
    #[must_use]
    pub fn annotations(&self, author: &str) -> Vec<Annotation> {
        if self.kind.is_graph() {
            let style = Style {
                color: Some(self.color),
                opacity: self.opacity,
                ..Style::default()
            };
            return match self.points[..] {
                [from, to] => draw_all(self.page, from, to, self.kind, style, author),
                _ => Vec::new(),
            };
        }
        self.annotation(author).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: PagePoint = PagePoint { x: 100.0, y: 100.0 };

    fn close(a: PagePoint, b: PagePoint) -> bool {
        length(a, b) < 0.001
    }

    fn at(x: f32, y: f32) -> PagePoint {
        PagePoint { x, y }
    }

    #[test]
    fn shift_snaps_to_fifteen_degree_steps_at_the_same_length() {
        let nearly_flat = PagePoint { x: 200.0, y: 104.0 };
        let snapped = snap(ORIGIN, nearly_flat);
        assert!((snapped.y - ORIGIN.y).abs() < 0.001, "flat: {snapped:?}");
        assert!((length(ORIGIN, snapped) - length(ORIGIN, nearly_flat)).abs() < 0.001);
        let near_thirty = PagePoint {
            x: 100.0 + 100.0 * 31f32.to_radians().cos(),
            y: 100.0 + 100.0 * 31f32.to_radians().sin(),
        };
        let thirty = PagePoint {
            x: 100.0 + 100.0 * 30f32.to_radians().cos(),
            y: 100.0 + 100.0 * 30f32.to_radians().sin(),
        };
        assert!(close(snap(ORIGIN, near_thirty), thirty));
        assert!(
            close(snap(ORIGIN, ORIGIN), ORIGIN),
            "no length, nothing to snap"
        );
    }

    #[test]
    fn shift_makes_a_box_square_whichever_way_it_is_dragged() {
        assert!(close(square(ORIGIN, at(160.0, 120.0)), at(160.0, 160.0)));
        assert!(close(square(ORIGIN, at(80.0, 30.0)), at(30.0, 30.0)));
        assert!(close(
            constrain(Kind::Ellipse, ORIGIN, at(90.0, 150.0)),
            at(50.0, 150.0)
        ));
        let line_end = constrain(Kind::Line, ORIGIN, at(200.0, 104.0));
        assert!(
            (line_end.y - ORIGIN.y).abs() < 0.001,
            "a line snaps instead"
        );
    }

    #[test]
    fn a_drag_makes_a_line_or_an_arrow_and_a_click_makes_nothing() {
        let to = PagePoint { x: 160.0, y: 180.0 };
        let arrow = draw(0, ORIGIN, to, Kind::Arrow, Style::default(), "me").expect("long enough");
        assert_eq!(arrow.shape, Shape::Line(ORIGIN, to));
        assert_eq!(arrow.ends, [LineEnd::None, LineEnd::OpenArrow]);
        assert_eq!(arrow.style.width, WIDTH);
        assert!(is_arrow(&arrow));
        let line = draw(0, ORIGIN, to, Kind::Line, Style::default(), "me").expect("long enough");
        assert!(is_line(&line) && !is_arrow(&line));
        let click = PagePoint { x: 101.0, y: 101.0 };
        assert!(draw(0, ORIGIN, click, Kind::Line, Style::default(), "me").is_none());
    }

    #[test]
    fn a_drag_makes_a_box_from_corner_to_corner_and_a_thin_one_makes_nothing() {
        let ellipse = draw(
            1,
            at(160.0, 180.0),
            ORIGIN,
            Kind::Ellipse,
            Style::default(),
            "me",
        )
        .expect("big enough");
        assert_eq!(
            ellipse.shape,
            Shape::Boxed(Boxed::Circle, rect_between(ORIGIN, at(160.0, 180.0)))
        );
        assert_eq!(ellipse.ends, [LineEnd::None; 2]);
        assert_eq!(kind_of(&ellipse), Some(Kind::Ellipse));
        let rectangle = draw(
            1,
            ORIGIN,
            at(160.0, 180.0),
            Kind::Rectangle,
            Style::default(),
            "me",
        )
        .expect("big enough");
        assert_eq!(kind_of(&rectangle), Some(Kind::Rectangle));
        assert!(
            draw(
                1,
                ORIGIN,
                at(200.0, 101.0),
                Kind::Rectangle,
                Style::default(),
                "me"
            )
            .is_none(),
            "a box one point high is a slip"
        );
    }

    #[test]
    fn the_preview_outlines_a_closed_box_and_ellipse() {
        let rectangle = outline(Kind::Rectangle, ORIGIN, at(140.0, 120.0));
        assert_eq!(rectangle.len(), 5);
        assert_eq!(rectangle.first(), rectangle.last());
        let ellipse = outline(Kind::Ellipse, ORIGIN, at(140.0, 120.0));
        assert!(close(ellipse[0], at(140.0, 110.0)));
        assert!(close(ellipse[0], *ellipse.last().expect("points")));
        assert!(ellipse.iter().all(|point| {
            let (dx, dy) = ((point.x - 120.0) / 20.0, (point.y - 110.0) / 10.0);
            (dx.hypot(dy) - 1.0).abs() < 0.001
        }));
        assert_eq!(
            outline(Kind::Arrow, ORIGIN, at(1.0, 2.0)),
            vec![ORIGIN, at(1.0, 2.0)]
        );
    }

    #[test]
    fn a_kind_round_trips_through_its_name_with_its_count() {
        for kind in [
            Kind::Star(7),
            Kind::Regular(3),
            Kind::Cloud,
            Kind::PolyLine,
            Kind::Arrow,
        ] {
            assert_eq!(Kind::parse(&kind.to_string()), Some(kind));
        }
        assert_eq!(Kind::Star(7).to_string(), "star:7");
        assert_eq!(Kind::parse("star:2"), None, "fewer points than a star has");
        assert_eq!(Kind::parse("polygon:5"), None);
    }

    #[test]
    fn a_dragged_star_or_polygon_is_a_polygon_annotation() {
        let star = draw(
            0,
            ORIGIN,
            at(200.0, 200.0),
            Kind::Star(5),
            Style::default(),
            "me",
        )
        .expect("big enough");
        let Shape::Path(Path::Polygon, ref corners) = star.shape else {
            panic!("a polygon, not {:?}", star.shape);
        };
        assert_eq!(corners.len(), 10);
        assert_eq!(kind_of(&star), Some(Kind::Polygon));
        assert_eq!(
            outline(Kind::Regular(6), ORIGIN, at(200.0, 200.0)).len(),
            7,
            "six corners and back to the first"
        );
    }

    #[test]
    fn clicked_points_make_a_polygon_a_polyline_or_a_cloud() {
        let points = [at(0.0, 0.0), at(50.0, 0.0), at(50.0, 40.0), at(50.2, 40.1)];
        let cloud = trace(0, &points, Kind::Cloud, Style::default(), "me").expect("three corners");
        assert_eq!(
            cloud.shape,
            Shape::Path(Path::Polygon, points[..3].to_vec()),
            "the double-click's repeat dropped"
        );
        assert_eq!(cloud.cloud, Some(CLOUD_INTENSITY));
        assert_eq!(kind_of(&cloud), Some(Kind::Cloud));
        let polyline =
            trace(0, &points[..2], Kind::PolyLine, Style::default(), "me").expect("two points");
        assert_eq!(kind_of(&polyline), Some(Kind::PolyLine));
        assert!(trace(0, &points[..2], Kind::Polygon, Style::default(), "me").is_none());
        assert!(!enough(Kind::Line, &points), "a line is dragged");
        assert!(
            draw(
                0,
                ORIGIN,
                at(200.0, 200.0),
                Kind::Polygon,
                Style::default(),
                "me"
            )
            .is_none()
        );
        let Some(Change::UpdateAnnotation(plain)) = set_cloud(&cloud, false) else {
            panic!("one update");
        };
        assert_eq!(kind_of(&plain), Some(Kind::Polygon));
        assert!(
            set_cloud(&polyline, true).is_none(),
            "a polyline encloses nothing"
        );
        assert!(set_ends(&polyline, [LineEnd::None, LineEnd::OpenArrow]).is_some());
        assert!(set_ends(&cloud, [LineEnd::None, LineEnd::OpenArrow]).is_none());
    }

    #[test]
    fn a_click_hits_a_polygon_s_sides_and_a_filled_one_s_inside() {
        let corners = [at(0.0, 0.0), at(100.0, 0.0), at(0.0, 100.0)];
        let mut polygon =
            trace(0, &corners, Kind::Polygon, Style::default(), "me").expect("enough");
        assert!(hits(&polygon, at(-1.0, 50.0), 1.5), "on its closing side");
        assert!(!hits(&polygon, at(20.0, 20.0), 1.5));
        polygon.fill = FILLS[1];
        assert!(hits(&polygon, at(20.0, 20.0), 1.5));
        let polyline = trace(0, &corners, Kind::PolyLine, Style::default(), "me").expect("enough");
        assert!(
            !hits(&polyline, at(-4.0, 50.0), 1.5),
            "a polyline isn't closed"
        );
    }

    #[test]
    fn changing_the_ends_is_one_change_only_when_they_change() {
        let to = PagePoint { x: 200.0, y: 100.0 };
        let line = draw(0, ORIGIN, to, Kind::Line, Style::default(), "me").expect("long enough");
        assert!(set_ends(&line, [LineEnd::None; 2]).is_none());
        let Some(Change::UpdateAnnotation(changed)) =
            set_ends(&line, [LineEnd::Circle, LineEnd::ClosedArrow])
        else {
            panic!("one update");
        };
        assert_eq!(changed.ends, [LineEnd::Circle, LineEnd::ClosedArrow]);
        assert!(is_arrow(&changed));
    }

    #[test]
    fn width_dash_and_fill_are_one_change_each_and_a_line_takes_no_fill() {
        let boxed = draw(
            0,
            ORIGIN,
            at(200.0, 200.0),
            Kind::Rectangle,
            Style::default(),
            "me",
        )
        .expect("big enough");
        assert!(set_width(&boxed, WIDTH).is_none());
        let Some(Change::UpdateAnnotation(wide)) = set_width(&boxed, 4.0) else {
            panic!("one update");
        };
        assert_eq!(wide.style.width, 4.0);
        let Some(Change::UpdateAnnotation(dotted)) = set_dash(&boxed, Dash::Dotted) else {
            panic!("one update");
        };
        assert_eq!(dotted.dash, vec![2.0, 2.0]);
        assert_eq!(look_of(&dotted).map(|look| look.dash), Some(Dash::Dotted));
        assert!(set_dash(&boxed, Dash::Solid).is_none());
        let Some(Change::UpdateAnnotation(filled)) = set_fill(&boxed, FILLS[2]) else {
            panic!("one update");
        };
        assert_eq!(filled.fill, FILLS[2]);
        let line = draw(
            0,
            ORIGIN,
            at(200.0, 100.0),
            Kind::Line,
            Style::default(),
            "me",
        )
        .expect("long enough");
        assert!(set_fill(&line, FILLS[1]).is_none(), "a line has no inside");
        assert!(set_dash(&line, Dash::Dashed).is_some());
        assert_eq!(Dash::of(&[3.0]), Dash::Dashed, "another app's pattern");
    }

    #[test]
    fn a_click_hits_a_box_s_border_and_a_filled_box_s_inside() {
        let mut boxed = draw(
            0,
            ORIGIN,
            at(200.0, 200.0),
            Kind::Rectangle,
            Style::default(),
            "me",
        )
        .expect("big enough");
        assert!(hits(&boxed, at(100.5, 150.0), 1.5), "on the left side");
        assert!(!hits(&boxed, at(150.0, 150.0), 1.5), "inside an empty box");
        assert!(!hits(&boxed, at(90.0, 150.0), 1.5), "outside");
        boxed.fill = FILLS[1];
        assert!(hits(&boxed, at(150.0, 150.0), 1.5), "inside a filled box");
        let ellipse = draw(
            0,
            ORIGIN,
            at(200.0, 150.0),
            Kind::Ellipse,
            Style::default(),
            "me",
        )
        .expect("big enough");
        assert!(hits(&ellipse, at(150.0, 100.5), 1.5), "on its top");
        assert!(!hits(&ellipse, at(150.0, 125.0), 1.5), "its empty middle");
        assert!(!hits(&ellipse, at(101.0, 101.0), 1.5), "its box's corner");
    }

    #[test]
    fn distance_is_measured_to_the_nearest_point_of_the_line() {
        let to = PagePoint { x: 200.0, y: 100.0 };
        assert!((distance(ORIGIN, to, PagePoint { x: 150.0, y: 103.0 }) - 3.0).abs() < 0.001);
        assert!((distance(ORIGIN, to, PagePoint { x: 204.0, y: 103.0 }) - 5.0).abs() < 0.001);
        assert!((distance(ORIGIN, ORIGIN, PagePoint { x: 103.0, y: 104.0 }) - 5.0).abs() < 0.001);
    }

    #[test]
    fn the_canvas_s_drawn_shape_parses_into_an_annotation() {
        let data = serde_json::json!({
            "page": 2,
            "kind": "arrow",
            "points": [[10.0, 20.0], [110.0, 20.0]],
            "color": [1.0, 0.0, 0.0],
            "opacity": 0.5,
        });
        let drawn = Drawn::parse(&data).expect("parses");
        assert_eq!(drawn.page, 2);
        assert_eq!(drawn.kind, Kind::Arrow);
        let arrow = drawn.annotation("me").expect("long enough");
        assert_eq!(arrow.style.color, Some([1.0, 0.0, 0.0]));
        assert!((arrow.style.opacity - 0.5).abs() < f32::EPSILON);
        assert!(
            Drawn::parse(
                &serde_json::json!({"page": 0, "kind": "blob", "points": [], "color": [0, 0, 0]})
            )
            .is_none()
        );
        let ellipse = serde_json::json!({
            "page": 0,
            "kind": "ellipse",
            "points": [[10.0, 20.0], [110.0, 80.0]],
            "color": [0.0, 0.0, 1.0],
        });
        let drawn = Drawn::parse(&ellipse).expect("parses");
        assert_eq!(
            drawn.annotation("me").map(|e| e.shape),
            Some(Shape::Boxed(
                Boxed::Circle,
                rect_between(at(10.0, 20.0), at(110.0, 80.0))
            ))
        );
    }

    #[test]
    fn all_ten_new_shape_kinds_round_trip_and_classify_correctly() {
        let cases = [
            (
                Kind::DoubleArrow,
                "double_arrow",
                false,
                true,
                false,
                false,
                [LineEnd::OpenArrow, LineEnd::OpenArrow],
            ),
            (
                Kind::ElbowLine,
                "elbow_line",
                false,
                true,
                false,
                true,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::ElbowArrow,
                "elbow_arrow",
                false,
                true,
                false,
                true,
                [LineEnd::None, LineEnd::OpenArrow],
            ),
            (
                Kind::ElbowDoubleArrow,
                "elbow_double_arrow",
                false,
                true,
                false,
                true,
                [LineEnd::OpenArrow, LineEnd::OpenArrow],
            ),
            (
                Kind::Parallelogram,
                "parallelogram",
                true,
                false,
                false,
                false,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::Triangle,
                "triangle",
                true,
                false,
                false,
                false,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::Diamond,
                "diamond",
                true,
                false,
                false,
                false,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::Graph2DQuad1,
                "graph_2d_quad1",
                true,
                false,
                true,
                false,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::Graph2DQuad4,
                "graph_2d_quad4",
                true,
                false,
                true,
                false,
                [LineEnd::None, LineEnd::None],
            ),
            (
                Kind::Graph3D,
                "graph_3d",
                true,
                false,
                true,
                false,
                [LineEnd::None, LineEnd::None],
            ),
        ];
        for (kind, name, is_box, has_ends, is_graph, is_elbow, ends) in cases {
            assert_eq!(kind.to_string(), name);
            assert_eq!(Kind::parse(name), Some(kind));
            assert_eq!(kind.is_box(), is_box, "{kind:?} is_box");
            assert_eq!(kind.has_ends(), has_ends, "{kind:?} has_ends");
            assert_eq!(kind.is_graph(), is_graph, "{kind:?} is_graph");
            assert_eq!(kind.is_elbow(), is_elbow, "{kind:?} is_elbow");
            assert_eq!(kind.ends(), ends, "{kind:?} ends");
            assert_eq!(
                kind.is_closed(),
                !has_ends && !is_graph,
                "{kind:?} is_closed"
            );
        }
    }

    #[test]
    fn snap_point_rounds_to_grid_and_ignores_invalid_steps() {
        assert!(close(snap_point(at(17.4, 23.8), 10.0), at(20.0, 20.0)));
        assert!(close(snap_point(at(-14.0, 26.0), 12.0), at(-12.0, 24.0)));
        assert!(close(snap_point(at(13.2, 47.9), 0.0), at(13.2, 47.9)));
        assert!(close(snap_point(at(13.2, 47.9), -5.0), at(13.2, 47.9)));
        assert!(close(snap_point(at(13.2, 47.9), f32::NAN), at(13.2, 47.9)));
    }

    #[test]
    fn new_connector_and_polygon_shapes_build_expected_outlines_and_annotations() {
        let from = at(100.0, 100.0);
        let to = at(200.0, 160.0);

        let dbl =
            draw(0, from, to, Kind::DoubleArrow, Style::default(), "me").expect("double arrow");
        assert_eq!(dbl.shape, Shape::Line(from, to));
        assert_eq!(dbl.ends, [LineEnd::OpenArrow, LineEnd::OpenArrow]);
        assert_eq!(outline(Kind::DoubleArrow, from, to), vec![from, to]);

        for elbow in [Kind::ElbowLine, Kind::ElbowArrow, Kind::ElbowDoubleArrow] {
            let expected_pts = vec![from, at(200.0, 100.0), to];
            assert_eq!(outline(elbow, from, to), expected_pts);
            let annot = draw(0, from, to, elbow, Style::default(), "me").expect("elbow");
            assert_eq!(annot.shape, Shape::Path(Path::PolyLine, expected_pts));
            assert_eq!(annot.ends, elbow.ends());
        }

        let para_ring = outline(Kind::Parallelogram, from, to);
        assert_eq!(para_ring.len(), 5);
        assert_eq!(para_ring.first(), para_ring.last());
        assert!(close(para_ring[0], at(120.0, 100.0)));
        assert!(close(para_ring[2], at(180.0, 160.0)));
        let para = draw(0, from, to, Kind::Parallelogram, Style::default(), "me").expect("para");
        assert_eq!(
            para.shape,
            Shape::Path(Path::Polygon, para_ring[..4].to_vec())
        );

        let tri_ring = outline(Kind::Triangle, from, to);
        assert_eq!(tri_ring.len(), 4);
        assert_eq!(tri_ring.first(), tri_ring.last());
        assert!(close(tri_ring[0], at(150.0, 100.0)));
        let tri = draw(0, from, to, Kind::Triangle, Style::default(), "me").expect("triangle");
        assert_eq!(
            tri.shape,
            Shape::Path(Path::Polygon, tri_ring[..3].to_vec())
        );

        let dia_ring = outline(Kind::Diamond, from, to);
        assert_eq!(dia_ring.len(), 5);
        assert_eq!(dia_ring.first(), dia_ring.last());
        assert!(close(dia_ring[0], at(150.0, 100.0)));
        assert!(close(dia_ring[1], at(200.0, 130.0)));
        let dia = draw(0, from, to, Kind::Diamond, Style::default(), "me").expect("diamond");
        assert_eq!(
            dia.shape,
            Shape::Path(Path::Polygon, dia_ring[..4].to_vec())
        );
    }

    #[test]
    fn coordinate_graphs_emit_axes_and_ticks_in_preview_strokes_and_drawn_annotations() {
        let from = at(100.0, 100.0);
        let to = at(300.0, 200.0);

        let q1_strokes = preview_strokes(Kind::Graph2DQuad1, from, to);
        assert_eq!(q1_strokes.len(), 8);
        assert_eq!(
            q1_strokes[0],
            (
                vec![at(100.0, 200.0), at(100.0, 100.0)],
                [LineEnd::None, LineEnd::OpenArrow]
            )
        );
        assert_eq!(
            q1_strokes[1],
            (
                vec![at(100.0, 200.0), at(300.0, 200.0)],
                [LineEnd::None, LineEnd::OpenArrow]
            )
        );
        assert!(
            q1_strokes[2..]
                .iter()
                .all(|(_, ends)| *ends == [LineEnd::None; 2])
        );

        let q4_strokes = preview_strokes(Kind::Graph2DQuad4, from, to);
        assert_eq!(q4_strokes.len(), 10);
        assert_eq!(
            q4_strokes[0],
            (
                vec![at(200.0, 200.0), at(200.0, 100.0)],
                [LineEnd::OpenArrow, LineEnd::OpenArrow]
            )
        );
        assert_eq!(
            q4_strokes[1],
            (
                vec![at(100.0, 150.0), at(300.0, 150.0)],
                [LineEnd::OpenArrow, LineEnd::OpenArrow]
            )
        );

        let g3d_strokes = preview_strokes(Kind::Graph3D, from, to);
        assert_eq!(g3d_strokes.len(), 3);
        let origin = at(172.0, 162.0);
        assert!(close(g3d_strokes[0].0[0], origin));
        assert!(close(g3d_strokes[0].0[1], at(172.0, 100.0)));
        assert!(close(g3d_strokes[1].0[1], at(300.0, 162.0)));
        assert!(close(g3d_strokes[2].0[1], at(100.0, 200.0)));
        assert!(
            g3d_strokes
                .iter()
                .all(|(_, ends)| *ends == [LineEnd::None, LineEnd::OpenArrow])
        );

        assert!(
            draw_all(
                0,
                from,
                at(101.0, 101.0),
                Kind::Graph2DQuad1,
                Style::default(),
                "me"
            )
            .is_empty()
        );

        let drawn = Drawn::parse(&serde_json::json!({
            "page": 3,
            "kind": "graph_3d",
            "points": [[100.0, 100.0], [300.0, 200.0]],
            "color": [0.1, 0.2, 0.3],
            "opacity": 0.9,
        }))
        .expect("graph parses");
        let annots = drawn.annotations("Ada");
        assert_eq!(annots.len(), 3);
        assert!(annots.iter().all(|a| {
            a.page == 3
                && matches!(a.shape, Shape::Line(..))
                && a.ends == [LineEnd::None, LineEnd::OpenArrow]
                && a.style.color == Some([0.1, 0.2, 0.3])
        }));

        let single = Drawn::parse(&serde_json::json!({
            "page": 0,
            "kind": "diamond",
            "points": [[10.0, 20.0], [110.0, 80.0]],
            "color": [0.0, 0.5, 0.0],
        }))
        .expect("diamond parses");
        assert_eq!(single.annotations("Ada").len(), 1);
    }
}
