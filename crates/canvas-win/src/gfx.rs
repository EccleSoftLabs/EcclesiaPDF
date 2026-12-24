//! Direct2D drawing primitives for the Windows page canvas: stateless helpers operating directly on
//! NSH's active [`ID2D1DeviceContext`], plus DIP-to-physical-pixel transform math so tiles render at
//! crisp 1:1 device pixels regardless of window DPI.

use std::cell::OnceCell;
use std::mem::ManuallyDrop;

use ecclesia_canvas::page::host::{
    InkEffect, LaserCursorStyle, LaserMode, LaserStrokeStyle, TextAlign, TriangleDirection,
    WASH_OPACITY, Wash, WetInkSpan,
};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_FILL_MODE_ALTERNATE, D2D1_FILL_MODE_WINDING, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES, D2D1_BUFFER_PRECISION_8BPC_UNORM,
    D2D1_CAP_STYLE_ROUND, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED, D2D1_COLOR_SPACE_SRGB,
    D2D1_COMBINE_MODE_EXCLUDE, D2D1_DEFAULT_FLATTENING_TOLERANCE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_LINE_JOIN_ROUND, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_PRIMITIVE_BLEND_MIN,
    D2D1_PRIMITIVE_BLEND_SOURCE_OVER, D2D1_QUADRATIC_BEZIER_SEGMENT,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    ID2D1Bitmap1, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry,
    ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RadialGradientBrush, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, ID2D1StrokeStyle1,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{Error, HSTRING, Interface, Result};
use windows_numerics::{Matrix3x2, Vector2};

/// A colour, from `0xRRGGBB`.
pub(crate) fn color(rgb: u32) -> D2D1_COLOR_F {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    D2D1_COLOR_F {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

/// A rectangle for Direct2D.
pub(crate) fn rect(r: &ecclesia_canvas::Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x0,
        top: r.y0,
        right: r.x1,
        bottom: r.y1,
    }
}

/// Builds the Direct2D transform that maps local physical pixel coordinates `(px, py)` through
/// `(1 / scale_x, 1 / scale_y)` into local DIPs and then applies NSH's world transform `prev`.
///
/// Direct2D uses row-vector multiplication (`p' = p * M`), so scaling local pixels before `prev`
/// scales the first row by `1 / scale_x` and the second row by `1 / scale_y` while keeping the
/// translation `(M31, M32)` intact.
pub(crate) fn pixel_transform(prev: &Matrix3x2, scale_x: f32, scale_y: f32) -> Matrix3x2 {
    Matrix3x2 {
        M11: prev.M11 / scale_x,
        M12: prev.M12 / scale_x,
        M21: prev.M21 / scale_y,
        M22: prev.M22 / scale_y,
        M31: prev.M31,
        M32: prev.M32,
    }
}

/// Queries the [`ID2D1Factory1`] that owns `dc` and creates the round-cap, round-join stroke style
/// used for ink polylines.
pub(crate) fn factory_and_round(
    dc: &ID2D1DeviceContext,
) -> Result<(ID2D1Factory1, ID2D1StrokeStyle1)> {
    // SAFETY: COM calls on the live Direct2D context and the factory it returns.
    unsafe {
        let factory: ID2D1Factory1 = dc.GetFactory()?.cast()?;
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        let round = factory.CreateStrokeStyle(&props, None)?;
        Ok((factory, round))
    }
}

/// Creates an opaque `width` × `height` BGRA bitmap on `dc` at 96 DPI (one unit = one pixel).
pub(crate) fn bitmap(
    dc: &ID2D1DeviceContext,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<ID2D1Bitmap1> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(bgra.len()) {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: `bgra` has been verified to hold `height` rows of `width * 4` bytes and lives for the call.
    unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(bgra.as_ptr().cast()),
            width * 4,
            &props,
        )
    }
}

/// Sets `dc` and `brush` up for a fill laid as `wash`; the caller restores source-over afterwards.
///
/// # Safety
///
/// Must be called between `BeginDraw` and `EndDraw`, with a brush created by `dc`.
unsafe fn set_wash(dc: &ID2D1DeviceContext, brush: &ID2D1SolidColorBrush, wash: Wash) {
    // SAFETY: caller guarantees `dc` is in an active draw pass and owns `brush`.
    unsafe {
        match wash {
            Wash::Darkest => dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_MIN),
            Wash::Translucent => brush.SetOpacity(WASH_OPACITY),
        }
    }
}

/// Fills `dest` with `rgb`, reusing `brush`.
pub(crate) fn fill(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    dest: &D2D_RECT_F,
    rgb: u32,
) {
    let c = color(rgb);
    // SAFETY: called inside NSH's active Direct2D draw pass; `brush` belongs to `dc` and `dest` lives for the call.
    unsafe {
        brush.SetColor(&c);
        brush.SetOpacity(1.0);
        dc.FillRectangle(dest, brush);
    }
}

/// Draws `bitmap` stretched into `dest` at `opacity`.
pub(crate) fn draw_bitmap(
    dc: &ID2D1DeviceContext,
    bitmap: &ID2D1Bitmap1,
    dest: &D2D_RECT_F,
    opacity: f32,
) {
    // SAFETY: called inside NSH's active Direct2D draw pass with live COM objects.
    unsafe {
        dc.DrawBitmap(
            bitmap,
            Some(std::ptr::from_ref(dest)),
            opacity,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            None,
        );
    }
}

/// Fills `quads` (corners in pixels, in order around each) with `rgb` as a highlighter wash, reusing `brush`.
pub(crate) fn highlight(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    quads: &[[(f32, f32); 4]],
    rgb: u32,
    wash: Wash,
) -> Result<()> {
    if quads.is_empty() {
        return Ok(());
    }
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    let c = color(rgb);
    // SAFETY: called inside NSH's active Direct2D draw pass; geometry, sink, and brush live for the calls.
    unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        for quad in quads {
            sink.BeginFigure(at(quad[0]), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&[at(quad[1]), at(quad[2]), at(quad[3])]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        sink.Close()?;
        brush.SetColor(&c);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        set_wash(dc, brush, wash);
        dc.FillGeometry(&geometry, brush, None::<&ID2D1Brush>);
        brush.SetOpacity(1.0);
        dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    Ok(())
}

/// Fills `dest` with corners rounded by `radius` pixels, laid as `wash` says (the reading ruler's band),
/// reusing `brush`.
pub(crate) fn band(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    dest: &D2D_RECT_F,
    radius: f32,
    rgb: u32,
    wash: Wash,
) {
    let rounded = D2D1_ROUNDED_RECT {
        rect: *dest,
        radiusX: radius,
        radiusY: radius,
    };
    let c = color(rgb);
    // SAFETY: called inside NSH's active Direct2D draw pass; brush and `rounded` live for the calls.
    unsafe {
        brush.SetColor(&c);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        set_wash(dc, brush, wash);
        dc.FillRoundedRectangle(&rounded, brush);
        brush.SetOpacity(1.0);
        dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
}

/// Computes the three triangle vertices inside `dest` pointing in `direction`.
pub(crate) fn rounded_triangle_vertices(
    dest: &D2D_RECT_F,
    direction: TriangleDirection,
) -> [(f32, f32); 3] {
    let cx = (dest.left + dest.right) * 0.5;
    let cy = (dest.top + dest.bottom) * 0.5;
    match direction {
        TriangleDirection::Up => [
            (cx, dest.top),
            (dest.right, dest.bottom),
            (dest.left, dest.bottom),
        ],
        TriangleDirection::Down => [
            (dest.left, dest.top),
            (dest.right, dest.top),
            (cx, dest.bottom),
        ],
        TriangleDirection::Left => [
            (dest.left, cy),
            (dest.right, dest.top),
            (dest.right, dest.bottom),
        ],
        TriangleDirection::Right => [
            (dest.left, dest.top),
            (dest.right, cy),
            (dest.left, dest.bottom),
        ],
    }
}

/// Fills an antialiased triangle with softly rounded corners inside `dest`, pointing in `direction`,
/// reusing `brush`.
pub(crate) fn rounded_triangle(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    dest: &D2D_RECT_F,
    direction: TriangleDirection,
    corner_radius: f32,
    rgb: u32,
) -> Result<()> {
    let width = dest.right - dest.left;
    let height = dest.bottom - dest.top;
    if !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()) {
        return Ok(());
    }
    let verts = rounded_triangle_vertices(dest, direction);
    let edge_len = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let min_edge = edge_len(verts[0], verts[1])
        .min(edge_len(verts[1], verts[2]))
        .min(edge_len(verts[2], verts[0]));
    if min_edge <= 0.0 {
        return Ok(());
    }
    let radius = if corner_radius.is_finite() {
        corner_radius.clamp(0.0, min_edge * 0.38)
    } else {
        0.0
    };
    let offset_toward = |from: (f32, f32), toward: (f32, f32)| {
        let dx = toward.0 - from.0;
        let dy = toward.1 - from.1;
        let len = dx.hypot(dy);
        if len > 0.0 {
            (from.0 + dx / len * radius, from.1 + dy / len * radius)
        } else {
            from
        }
    };
    let corners = [0, 1, 2].map(|i| {
        let prev = verts[(i + 2) % 3];
        let curr = verts[i];
        let next = verts[(i + 1) % 3];
        (offset_toward(curr, prev), curr, offset_toward(curr, next))
    });
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    let c = color(rgb);
    // SAFETY: called inside NSH's active Direct2D draw pass; geometry, sink, and brush live for the calls.
    unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        sink.BeginFigure(at(corners[0].2), D2D1_FIGURE_BEGIN_FILLED);
        for i in [1, 2, 0] {
            let (p_in, vertex, p_out) = corners[i];
            sink.AddLine(at(p_in));
            let bezier = D2D1_QUADRATIC_BEZIER_SEGMENT {
                point1: at(vertex),
                point2: at(p_out),
            };
            sink.AddQuadraticBezier(&bezier);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        brush.SetColor(&c);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.FillGeometry(&geometry, brush, None::<&ID2D1Brush>);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    Ok(())
}

/// Solid RGB color and opacity (`0.0..=1.0`) for antialiased vector overlay primitives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SolidPaint {
    pub(crate) rgb: u32,
    pub(crate) alpha: f32,
}

/// Fills an antialiased circle centered at `center` (`(cx, cy)` in canvas device pixels) with
/// `radius` pixels using `paint`, reusing `brush` with zero per-frame allocations.
pub(crate) fn fill_circle(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    center: (f32, f32),
    radius: f32,
    paint: SolidPaint,
) {
    let alpha = paint.alpha.clamp(0.0, 1.0);
    let (cx, cy) = center;
    if !(cx.is_finite() && cy.is_finite() && radius.is_finite() && radius > 0.0 && alpha > 0.0) {
        return;
    }
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(paint.rgb)
    };
    let ellipse = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; `brush` belongs to `dc` and `ellipse` lives for the call.
    unsafe {
        brush.SetColor(&rgba);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.FillEllipse(&ellipse, brush);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
}

/// Strokes an antialiased circle centered at `center` (`(cx, cy)` in canvas device pixels) with
/// `radius` and stroke `width` pixels using `paint`, reusing `brush` with zero per-frame allocations.
pub(crate) fn stroke_circle(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    center: (f32, f32),
    radius: f32,
    width: f32,
    paint: SolidPaint,
) {
    let alpha = paint.alpha.clamp(0.0, 1.0);
    let (cx, cy) = center;
    if !(cx.is_finite()
        && cy.is_finite()
        && radius.is_finite()
        && radius > 0.0
        && width.is_finite()
        && width > 0.0
        && alpha > 0.0)
    {
        return;
    }
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(paint.rgb)
    };
    let ellipse = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; `brush` belongs to `dc` and `ellipse` lives for the call.
    unsafe {
        brush.SetColor(&rgba);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.DrawEllipse(&ellipse, brush, width, None::<&ID2D1StrokeStyle>);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
}

/// Strokes an antialiased line segment between `line[0]` and `line[1]` (in canvas device pixels)
/// with stroke `width` pixels and round caps using `paint`, reusing `brush` with zero allocations.
pub(crate) fn stroke_segment(
    dc: &ID2D1DeviceContext,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    line: [(f32, f32); 2],
    width: f32,
    paint: SolidPaint,
) {
    let alpha = paint.alpha.clamp(0.0, 1.0);
    let [(x0, y0), (x1, y1)] = line;
    if !(x0.is_finite()
        && y0.is_finite()
        && x1.is_finite()
        && y1.is_finite()
        && width.is_finite()
        && width > 0.0
        && alpha > 0.0)
    {
        return;
    }
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(paint.rgb)
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; `brush` and `round` belong to `dc`.
    unsafe {
        brush.SetColor(&rgba);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.DrawLine(
            Vector2 { X: x0, Y: y0 },
            Vector2 { X: x1, Y: y1 },
            brush,
            width,
            round,
        );
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
}

/// Fills an antialiased closed polygon through `points` (in canvas device pixels) using `paint`,
/// reusing `brush`.
pub(crate) fn fill_polygon(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32)],
    paint: SolidPaint,
) -> Result<()> {
    let alpha = paint.alpha.clamp(0.0, 1.0);
    if points.len() < 3 || alpha <= 0.0 {
        return Ok(());
    }
    if !points.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        return Ok(());
    }
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(paint.rgb)
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; geometry, sink, and brush live for the calls.
    unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        sink.BeginFigure(at(points[0]), D2D1_FIGURE_BEGIN_FILLED);
        for &pt in &points[1..] {
            sink.AddLine(at(pt));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        brush.SetColor(&rgba);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.FillGeometry(&geometry, brush, None::<&ID2D1Brush>);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    Ok(())
}

/// Returns a cached shared DirectWrite factory on the UI thread for crisp overlay text.
fn dwrite_factory() -> Result<IDWriteFactory> {
    thread_local! {
        static FACTORY: OnceCell<IDWriteFactory> = const { OnceCell::new() };
    }
    FACTORY.with(|cell| {
        if let Some(factory) = cell.get() {
            return Ok(factory.clone());
        }
        // SAFETY: `DWriteCreateFactory` creates an independent shared DirectWrite factory.
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let _ = cell.set(factory.clone());
        Ok(factory)
    })
}

/// Creates a reusable DirectWrite text format configured for single-line overlay text at
/// `font_size` pixels with horizontal `align`.
pub(crate) fn create_text_format(font_size: f32, align: TextAlign) -> Result<IDWriteTextFormat> {
    let factory = dwrite_factory()?;
    let alignment = match align {
        TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
    };
    // SAFETY: DirectWrite COM factory call with valid constant parameters.
    unsafe {
        let format = factory.CreateTextFormat(
            &HSTRING::from("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font_size,
            &HSTRING::from(""),
        )?;
        format.SetTextAlignment(alignment)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(format)
    }
}

/// Draws single-line antialiased text inside `dest` using a cached `format` and reusable `brush`.
pub(crate) fn draw_text(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    format: &IDWriteTextFormat,
    dest: &D2D_RECT_F,
    text: &str,
    rgb: u32,
    alpha: f32,
) {
    let width = dest.right - dest.left;
    let height = dest.bottom - dest.top;
    if text.is_empty() || !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite())
    {
        return;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let ink = D2D1_COLOR_F {
        a: alpha.clamp(0.0, 1.0),
        ..color(rgb)
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; format, brush, and UTF-16 slice live for the call.
    unsafe {
        brush.SetColor(&ink);
        brush.SetOpacity(1.0);
        dc.DrawText(
            &units,
            format,
            dest,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

/// Lays `rgb` at `alpha` (0 to 1) over all of `screen` except `hole`, reusing `brush`.
pub(crate) fn dim_outside(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    screen: &D2D_RECT_F,
    hole: &D2D1_ROUNDED_RECT,
    rgb: u32,
    alpha: f32,
) -> Result<()> {
    let shade = D2D1_COLOR_F {
        a: alpha.clamp(0.0, 1.0),
        ..color(rgb)
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; geometries, group, and brush live for the calls.
    unsafe {
        let outer: ID2D1Geometry = factory.CreateRectangleGeometry(screen)?.cast()?;
        let inner: ID2D1Geometry = factory.CreateRoundedRectangleGeometry(hole)?.cast()?;
        // Alternate filling leaves the inner rounded hole clear inside the outer screen rect.
        let group =
            factory.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &[Some(outer), Some(inner)])?;
        brush.SetColor(&shade);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        dc.FillGeometry(&group, brush, None::<&ID2D1Brush>);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    Ok(())
}

/// Draws an antialiased stroke through `points` (`x, y, width` in pixels) in `rgb`, with round caps and joins.
pub(crate) fn polyline(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32, f32)],
    rgb: u32,
) -> Result<()> {
    polyline_alpha(dc, factory, round, brush, points, rgb, 1.0)
}

/// Evaluates a quadratic Bézier curve `(a, ctrl, b)` at parameter `t` in `0.0..=1.0`.
#[inline]
fn quad_bezier(a: (f32, f32), ctrl: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let uu = u * u;
    let two_ut = 2.0 * u * t;
    let tt = t * t;
    (
        uu * a.0 + two_ut * ctrl.0 + tt * b.0,
        uu * a.1 + two_ut * ctrl.1 + tt * b.1,
    )
}

/// Draws a crisp straight-segmented antialiased polyline through `points` (`x, y, width` in pixels)
/// in `rgb` at `alpha` opacity (`0.0..=1.0`), with round caps and joins.
///
/// Used for geometric overlays (selection outlines, marquees, shape previews, ruler labels, UI
/// glyphs) where exact vertices must never be curved into ovals.
pub(crate) fn polyline_alpha(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32, f32)],
    rgb: u32,
    alpha: f32,
) -> Result<()> {
    let alpha = alpha.clamp(0.0, 1.0);
    if points.is_empty() || alpha <= 0.0 {
        return Ok(());
    }
    let at = |x: f32, y: f32| Vector2 { X: x, Y: y };
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(rgb)
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; brush, factory, and stroke style live for the calls.
    unsafe {
        brush.SetColor(&rgba);
        brush.SetOpacity(1.0);
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        match points {
            [] => {}
            [only] => {
                let r = (only.2 * 0.5).max(0.5);
                let ellipse = D2D1_ELLIPSE {
                    point: at(only.0, only.1),
                    radiusX: r,
                    radiusY: r,
                };
                dc.FillEllipse(&ellipse, brush);
            }
            [a, b] => {
                dc.DrawLine(
                    at(a.0, a.1),
                    at(b.0, b.1),
                    brush,
                    ((a.2 + b.2) * 0.5).max(0.5),
                    round,
                );
            }
            _ => {
                let first_w = points[0].2;
                let uniform_width = points.iter().all(|p| (p.2 - first_w).abs() <= 0.25);
                if uniform_width {
                    let geometry = factory.CreatePathGeometry()?;
                    let sink = geometry.Open()?;
                    sink.BeginFigure(at(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
                    for p in &points[1..] {
                        sink.AddLine(at(p.0, p.1));
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()?;
                    dc.DrawGeometry(&geometry, brush, first_w.max(0.5), round);
                } else {
                    for pair in points.windows(2) {
                        let (a, b) = (pair[0], pair[1]);
                        dc.DrawLine(
                            at(a.0, a.1),
                            at(b.0, b.1),
                            brush,
                            ((a.2 + b.2) * 0.5).max(0.5),
                            round,
                        );
                    }
                }
            }
        }
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    Ok(())
}

/// Pre-built GPU geometry for a smooth stroke so committed strokes never re-tessellate per frame
/// and variable-width translucent strokes (such as Pencil) have zero double-darkened overlap.
#[derive(Debug)]
pub(crate) struct CachedStroke {
    kind: StrokeGeomKind,
    bounds: (f32, f32, f32, f32),
    sparkles: Vec<(f32, f32, f32)>,
}

#[derive(Debug)]
enum StrokeGeomKind {
    Dot {
        cx: f32,
        cy: f32,
        radius: f32,
    },
    Stroked {
        geometry: ID2D1PathGeometry,
        width: f32,
    },
    FilledRibbon {
        geometry: ID2D1PathGeometry,
    },
}

/// Builds a reusable GPU [`CachedStroke`] from screen-space `(x, y, width)` samples.
///
/// Uniform-width strokes become a single midpoint quadratic Bezier `ID2D1PathGeometry` stroked
/// with `round`; variable-width strokes become a single closed ribbon `ID2D1PathGeometry` with
/// semicircular endcaps and `D2D1_FILL_MODE_WINDING`.
pub(crate) fn build_cached_stroke(
    factory: &ID2D1Factory1,
    points: &[(f32, f32, f32)],
    effect: InkEffect,
) -> Result<Option<CachedStroke>> {
    if points.is_empty() {
        return Ok(None);
    }
    let at = |x: f32, y: f32| Vector2 { X: x, Y: y };
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y, w) in points {
        let half = (w * 0.5).max(0.25);
        min_x = min_x.min(x - half);
        min_y = min_y.min(y - half);
        max_x = max_x.max(x + half);
        max_y = max_y.max(y + half);
    }
    let bounds = (min_x, min_y, max_x, max_y);
    let with_sparkles = effect.has_sparkles();
    let sparkles = if with_sparkles {
        collect_sparkles(points)
    } else {
        Vec::new()
    };

    if points.len() == 1 {
        let (cx, cy, w) = points[0];
        return Ok(Some(CachedStroke {
            kind: StrokeGeomKind::Dot {
                cx,
                cy,
                radius: (w * 0.5).max(0.5),
            },
            bounds,
            sparkles,
        }));
    }

    let first_w = points[0].2;
    let uniform_width = points.iter().all(|p| (p.2 - first_w).abs() <= 0.25);
    if uniform_width {
        // SAFETY: creating a Direct2D path geometry on the live factory.
        let geometry = unsafe {
            let geometry = factory.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            sink.BeginFigure(at(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            if points.len() == 2 {
                sink.AddLine(at(points[1].0, points[1].1));
            } else {
                let first_mid = (
                    (points[0].0 + points[1].0) * 0.5,
                    (points[0].1 + points[1].1) * 0.5,
                );
                sink.AddLine(at(first_mid.0, first_mid.1));
                for i in 1..points.len() - 1 {
                    let ctrl = points[i];
                    let next = points[i + 1];
                    let mid = ((ctrl.0 + next.0) * 0.5, (ctrl.1 + next.1) * 0.5);
                    let seg = D2D1_QUADRATIC_BEZIER_SEGMENT {
                        point1: at(ctrl.0, ctrl.1),
                        point2: at(mid.0, mid.1),
                    };
                    sink.AddQuadraticBezier(&seg);
                }
                let last = points[points.len() - 1];
                sink.AddLine(at(last.0, last.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            geometry
        };
        return Ok(Some(CachedStroke {
            kind: StrokeGeomKind::Stroked {
                geometry: geometry.into(),
                width: first_w.max(0.5),
            },
            bounds,
            sparkles,
        }));
    }

    // Variable-width stroke: sample midpoint quadratic Beziers and build a single filled ribbon
    // outline with semicircular endcaps so translucent strokes have zero cap-overlap darkening.
    let mut raw_samples: Vec<(f32, f32, f32)> = Vec::with_capacity(points.len() * 3);
    let push_sample = |out: &mut Vec<(f32, f32, f32)>, x: f32, y: f32, w: f32| {
        let half = (w * 0.5).max(0.25);
        if let Some(last) = out.last_mut()
            && (x - last.0).hypot(y - last.1) < 0.15
        {
            last.2 = last.2.max(half);
            return;
        }
        out.push((x, y, half));
    };

    push_sample(&mut raw_samples, points[0].0, points[0].1, points[0].2);
    if points.len() == 2 {
        push_sample(&mut raw_samples, points[1].0, points[1].1, points[1].2);
    } else {
        let mut prev = (
            (points[0].0 + points[1].0) * 0.5,
            (points[0].1 + points[1].1) * 0.5,
        );
        let mut prev_w = (points[0].2 + points[1].2) * 0.5;
        push_sample(&mut raw_samples, prev.0, prev.1, prev_w);
        for i in 1..points.len() - 1 {
            let ctrl = (points[i].0, points[i].1);
            let next = points[i + 1];
            let mid = ((ctrl.0 + next.0) * 0.5, (ctrl.1 + next.1) * 0.5);
            let mid_w = (points[i].2 + next.2) * 0.5;
            let chord = (mid.0 - prev.0).hypot(mid.1 - prev.1);
            let steps: usize = if chord > 8.0 {
                4
            } else if chord > 2.5 {
                2
            } else {
                1
            };
            for step in 1..=steps {
                let t = step as f32 / steps as f32;
                let pos = quad_bezier(prev, ctrl, mid, t);
                let w = prev_w + (mid_w - prev_w) * t;
                push_sample(&mut raw_samples, pos.0, pos.1, w);
            }
            prev = mid;
            prev_w = mid_w;
        }
        let last = points[points.len() - 1];
        push_sample(&mut raw_samples, last.0, last.1, last.2);
    }

    if raw_samples.len() < 2 {
        let (cx, cy, radius) = raw_samples[0];
        return Ok(Some(CachedStroke {
            kind: StrokeGeomKind::Dot {
                cx,
                cy,
                radius: radius.max(0.5),
            },
            bounds,
            sparkles,
        }));
    }

    let n = raw_samples.len();
    let mut left: Vec<(f32, f32)> = Vec::with_capacity(n);
    let mut right: Vec<(f32, f32)> = Vec::with_capacity(n);
    let mut tangents: Vec<(f32, f32)> = Vec::with_capacity(n);

    for i in 0..n {
        let (tx, ty) = if i == 0 {
            unit_dir(raw_samples[0], raw_samples[1])
        } else if i + 1 == n {
            unit_dir(raw_samples[n - 2], raw_samples[n - 1])
        } else {
            let d0 = unit_dir(raw_samples[i - 1], raw_samples[i]);
            let d1 = unit_dir(raw_samples[i], raw_samples[i + 1]);
            let sx = d0.0 + d1.0;
            let sy = d0.1 + d1.1;
            let len = sx.hypot(sy);
            if len > 1e-4 { (sx / len, sy / len) } else { d1 }
        };
        tangents.push((tx, ty));
        let (px, py, r) = raw_samples[i];
        let (lx, ly) = (-ty, tx);
        left.push((px + lx * r, py + ly * r));
        right.push((px - lx * r, py - ly * r));
    }

    const CAP_STEPS: usize = 6;
    // SAFETY: building a closed ribbon `ID2D1PathGeometry` on the live Direct2D factory.
    let geometry = unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        sink.BeginFigure(at(left[0].0, left[0].1), D2D1_FIGURE_BEGIN_FILLED);
        for &(lx, ly) in &left[1..] {
            sink.AddLine(at(lx, ly));
        }
        // Semicircular endcap around the last sample.
        let (ex, ey, er) = raw_samples[n - 1];
        let (efx, efy) = tangents[n - 1];
        let (elx, ely) = (-efy, efx);
        for s in 1..CAP_STEPS {
            let theta = std::f32::consts::PI * (s as f32 / CAP_STEPS as f32);
            let (sin_t, cos_t) = theta.sin_cos();
            let cx = ex + er * (cos_t * elx + sin_t * efx);
            let cy = ey + er * (cos_t * ely + sin_t * efy);
            sink.AddLine(at(cx, cy));
        }
        for &(rx, ry) in right.iter().rev() {
            sink.AddLine(at(rx, ry));
        }
        // Semicircular start cap around the first sample.
        let (sx, sy, sr) = raw_samples[0];
        let (sfx, sfy) = tangents[0];
        let (srx, sry) = (sfy, -sfx);
        for s in 1..CAP_STEPS {
            let theta = std::f32::consts::PI * (s as f32 / CAP_STEPS as f32);
            let (sin_t, cos_t) = theta.sin_cos();
            let cx = sx + sr * (cos_t * srx - sin_t * sfx);
            let cy = sy + sr * (cos_t * sry - sin_t * sfy);
            sink.AddLine(at(cx, cy));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        geometry
    };
    Ok(Some(CachedStroke {
        kind: StrokeGeomKind::FilledRibbon {
            geometry: geometry.into(),
        },
        bounds,
        sparkles,
    }))
}

/// Unit direction vector from sample `a` to sample `b`, defaulting to `(1.0, 0.0)`.
#[inline]
fn unit_dir(a: (f32, f32, f32), b: (f32, f32, f32)) -> (f32, f32) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = dx.hypot(dy);
    if len > 1e-4 {
        (dx / len, dy / len)
    } else {
        (1.0, 0.0)
    }
}

/// Samples subtle deterministic starlight sparkle dots `(x, y, radius)` along `points`.
fn collect_sparkles(points: &[(f32, f32, f32)]) -> Vec<(f32, f32, f32)> {
    if points.len() < 2 {
        return Vec::new();
    }
    let mut sparkles = Vec::new();
    let mut accum = 0.0_f32;
    let mut next_spacing = 20.0_f32;
    for i in 1..points.len() {
        let a = points[i - 1];
        let b = points[i];
        let seg_len = (b.0 - a.0).hypot(b.1 - a.1);
        accum += seg_len;
        if accum < next_spacing {
            continue;
        }
        accum = 0.0;
        let width = ((a.2 + b.2) * 0.5).max(1.5);
        let hash = (i as u32)
            .wrapping_mul(0x9e37_79b1)
            .wrapping_add(((b.0 * 3.0) as i32 as u32).wrapping_mul(0x85eb_ca6b))
            .wrapping_add(((b.1 * 3.0) as i32 as u32).wrapping_mul(0xc2b2_ae35));
        let frac_offset = ((hash & 0xff) as f32 / 255.0 - 0.5) * 0.56;
        let (dx, dy) = unit_dir(a, b);
        let (nx, ny) = (-dy, dx);
        let sx = b.0 + nx * width * frac_offset;
        let sy = b.1 + ny * width * frac_offset;
        let radius = (width * 0.17).clamp(0.85, 2.5);
        sparkles.push((sx, sy, radius));
        next_spacing = (width * 2.8).max(22.0) + ((hash >> 8) & 0x0f) as f32;
        if sparkles.len() >= 96 {
            break;
        }
    }
    sparkles
}

/// Renders a pre-built [`CachedStroke`] using either a solid color brush or a GPU linear gradient
/// effect brush (with subtle starlight sparkles when `effect.has_sparkles()`).
pub(crate) fn draw_cached_stroke(
    dc: &ID2D1DeviceContext,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    cached: &CachedStroke,
    rgb: u32,
    alpha: f32,
    effect: InkEffect,
) -> Result<()> {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return Ok(());
    }
    if effect.is_effect() {
        let gradient = create_effect_brush(dc, cached.bounds, alpha, effect)?;
        let grad_brush: ID2D1Brush = gradient.cast()?;
        // SAFETY: called inside NSH's active Direct2D draw pass with live GPU resources.
        unsafe {
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            draw_stroke_kind(dc, round, &cached.kind, &grad_brush);
            if effect.has_sparkles() && !cached.sparkles.is_empty() {
                let glint_rgb = match effect {
                    InkEffect::BrushedGold => 0xfffef2,
                    InkEffect::SatinRoseGold => 0xfff5f8,
                    _ => 0xf4f0ff,
                };
                let halo = D2D1_COLOR_F {
                    a: (alpha * 0.32).clamp(0.0, 1.0),
                    ..color(glint_rgb)
                };
                let core = D2D1_COLOR_F {
                    a: (alpha * 0.88).clamp(0.0, 1.0),
                    ..color(glint_rgb)
                };
                brush.SetOpacity(1.0);
                for &(sx, sy, sr) in &cached.sparkles {
                    brush.SetColor(&halo);
                    let outer = D2D1_ELLIPSE {
                        point: Vector2 { X: sx, Y: sy },
                        radiusX: sr * 1.9,
                        radiusY: sr * 1.9,
                    };
                    dc.FillEllipse(&outer, brush);
                    brush.SetColor(&core);
                    let inner = D2D1_ELLIPSE {
                        point: Vector2 { X: sx, Y: sy },
                        radiusX: sr,
                        radiusY: sr,
                    };
                    dc.FillEllipse(&inner, brush);
                }
            }
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    } else {
        let rgba = D2D1_COLOR_F {
            a: alpha,
            ..color(rgb)
        };
        let solid_brush: ID2D1Brush = brush.cast()?;
        // SAFETY: called inside NSH's active Direct2D draw pass with live GPU resources.
        unsafe {
            brush.SetColor(&rgba);
            brush.SetOpacity(1.0);
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            draw_stroke_kind(dc, round, &cached.kind, &solid_brush);
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }
    Ok(())
}

/// Issues a single GPU draw call for `kind` using `brush`.
///
/// # Safety
///
/// Must be called inside an active Direct2D draw pass on `dc` with a brush owned by `dc`.
unsafe fn draw_stroke_kind(
    dc: &ID2D1DeviceContext,
    round: &ID2D1StrokeStyle1,
    kind: &StrokeGeomKind,
    brush: &ID2D1Brush,
) {
    // SAFETY: caller guarantees `dc` is inside an active draw pass and owns `brush`.
    unsafe {
        match kind {
            StrokeGeomKind::Dot { cx, cy, radius } => {
                let ellipse = D2D1_ELLIPSE {
                    point: Vector2 { X: *cx, Y: *cy },
                    radiusX: *radius,
                    radiusY: *radius,
                };
                dc.FillEllipse(&ellipse, brush);
            }
            StrokeGeomKind::Stroked { geometry, width } => {
                dc.DrawGeometry(geometry, brush, *width, round);
            }
            StrokeGeomKind::FilledRibbon { geometry } => {
                dc.FillGeometry(geometry, brush, None::<&ID2D1Brush>);
            }
        }
    }
}

/// Builds a GPU linear gradient brush spanning the stroke bounding box diagonal `(min_x, min_y)`
/// to `(max_x, max_y)` using `effect`'s color stops and `alpha` opacity.
fn create_effect_brush(
    dc: &ID2D1DeviceContext,
    bounds: (f32, f32, f32, f32),
    alpha: f32,
    effect: InkEffect,
) -> Result<ID2D1LinearGradientBrush> {
    let raw_stops = effect.gradient_stops();
    let stops: Vec<D2D1_GRADIENT_STOP> = if raw_stops.len() >= 2 {
        raw_stops
            .iter()
            .map(|&(pos, rgb)| D2D1_GRADIENT_STOP {
                position: pos.clamp(0.0, 1.0),
                color: color(rgb),
            })
            .collect()
    } else {
        let base = color(effect.primary_color());
        vec![
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: base,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: base,
            },
        ]
    };
    let (min_x, min_y, mut max_x, mut max_y) = bounds;
    if (max_x - min_x).hypot(max_y - min_y) < 1.0 {
        max_x = min_x + 24.0;
        max_y = min_y + 24.0;
    }
    let linear_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: Vector2 { X: min_x, Y: min_y },
        endPoint: Vector2 { X: max_x, Y: max_y },
    };
    let brush_props = D2D1_BRUSH_PROPERTIES {
        opacity: alpha.clamp(0.0, 1.0),
        transform: Matrix3x2::identity(),
    };
    // SAFETY: creating Direct2D gradient stop collection and linear gradient brush on live `dc`.
    unsafe {
        let collection = dc.CreateGradientStopCollection(
            &stops,
            D2D1_COLOR_SPACE_SRGB,
            D2D1_COLOR_SPACE_SRGB,
            D2D1_BUFFER_PRECISION_8BPC_UNORM,
            D2D1_EXTEND_MODE_CLAMP,
            D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
        )?;
        dc.CreateLinearGradientBrush(&linear_props, Some(&brush_props), &collection)
    }
}

/// Draws a smooth freehand ink stroke through `points` (`x, y, width` in pixels) in `rgb` at
/// `alpha` opacity (`0.0..=1.0`), using midpoint quadratic Bezier curves for uniform strokes and
/// a single filled ribbon polygon for variable-width strokes (zero cap-overlap darkening).
pub(crate) fn smooth_polyline_alpha(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32, f32)],
    rgb: u32,
    alpha: f32,
) -> Result<()> {
    let alpha = alpha.clamp(0.0, 1.0);
    if points.is_empty() || alpha <= 0.0 {
        return Ok(());
    }
    // Fast path for 1-2 uniform points (such as the live predicted tip tail segment).
    if points.len() <= 2 {
        let uniform = points.len() == 1 || (points[0].2 - points[1].2).abs() <= 0.25;
        if uniform {
            return polyline_alpha(dc, factory, round, brush, points, rgb, alpha);
        }
    }
    if let Some(cached) = build_cached_stroke(factory, points, InkEffect::Solid)? {
        draw_cached_stroke(dc, round, brush, &cached, rgb, alpha, InkEffect::Solid)?;
    }
    Ok(())
}

/// Color, opacity, and Atelier effect finish for a GPU ink stroke.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StrokePaint {
    pub(crate) rgb: u32,
    pub(crate) alpha: f32,
    pub(crate) effect: InkEffect,
}

/// Draws a smooth freehand ink stroke styled with GPU gradient/metallic `paint.effect` (and
/// starlight sparkles when `paint.effect.has_sparkles()`) at `paint.alpha` opacity (`0.0..=1.0`).
pub(crate) fn smooth_polyline_effect(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32, f32)],
    paint: StrokePaint,
) -> Result<()> {
    if !paint.effect.is_effect() {
        return smooth_polyline_alpha(dc, factory, round, brush, points, paint.rgb, paint.alpha);
    }
    let alpha = paint.alpha.clamp(0.0, 1.0);
    if points.is_empty() || alpha <= 0.0 {
        return Ok(());
    }
    if let Some(cached) = build_cached_stroke(factory, points, paint.effect)? {
        draw_cached_stroke(dc, round, brush, &cached, paint.rgb, alpha, paint.effect)?;
    }
    Ok(())
}

/// Creates a dedicated offscreen [`ID2D1DeviceContext`] and reusable solid brush on the same
/// `ID2D1Device` as `dc`, allowing incremental wet-ink rendering while NSH's main `dc` is inside
/// `BeginDraw..EndDraw`.
pub(crate) fn create_wet_ink_dc(
    dc: &ID2D1DeviceContext,
) -> Result<(ID2D1DeviceContext, ID2D1SolidColorBrush)> {
    // SAFETY: creating a secondary Direct2D device context on the same live device.
    unsafe {
        let device = dc.GetDevice()?;
        let wet_dc = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        wet_dc.SetDpi(96.0, 96.0);
        let wet_brush = wet_dc.CreateSolidColorBrush(&color(0), None)?;
        Ok((wet_dc, wet_brush))
    }
}

/// Allocates a transparent premultiplied-BGRA offscreen target bitmap for incremental wet ink.
pub(crate) fn create_wet_ink_bitmap(
    wet_dc: &ID2D1DeviceContext,
    width: u32,
    height: u32,
) -> Result<ID2D1Bitmap1> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    // SAFETY: allocating a GPU-only Direct2D target bitmap of `width x height` pixels.
    unsafe { wet_dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &props) }
}

/// Clears `bitmap` to fully transparent `(0, 0, 0, 0)` on `wet_dc` and unbinds it as target.
pub(crate) fn clear_wet_ink_bitmap(
    wet_dc: &ID2D1DeviceContext,
    bitmap: &ID2D1Bitmap1,
) -> Result<()> {
    let transparent = D2D1_COLOR_F {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    // SAFETY: offscreen `wet_dc` is exclusively owned by `WinHost` and unbound immediately after `EndDraw`.
    unsafe {
        wet_dc.SetTarget(bitmap);
        wet_dc.BeginDraw();
        wet_dc.Clear(Some(&transparent));
        let res = wet_dc.EndDraw(None, None);
        wet_dc.SetTarget(None);
        res
    }
}

/// Appends only the newly finalized `spans` onto `bitmap` at full opacity (`alpha = 1.0`) in O(1)
/// per pointer move; final stroke translucency is applied once when compositing `bitmap`.
pub(crate) fn append_wet_ink_spans(
    wet_dc: &ID2D1DeviceContext,
    wet_brush: &ID2D1SolidColorBrush,
    round: &ID2D1StrokeStyle1,
    bitmap: &ID2D1Bitmap1,
    spans: &[WetInkSpan],
    rgb: u32,
) -> Result<()> {
    if spans.is_empty() {
        return Ok(());
    }
    let at = |x: f32, y: f32| Vector2 { X: x, Y: y };
    let opaque = color(rgb);
    // SAFETY: offscreen `wet_dc` is exclusively owned by `WinHost`; `SetTarget(None)` always runs before returning.
    unsafe {
        wet_dc.SetTarget(bitmap);
        wet_dc.BeginDraw();
        wet_dc.SetTransform(&Matrix3x2::identity());
        wet_dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        wet_dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        wet_brush.SetColor(&opaque);
        wet_brush.SetOpacity(1.0);
        for span in spans {
            let (s, e) = (span.start, span.end);
            if let Some(ctrl) = span.ctrl {
                let chord = (e.0 - s.0).hypot(e.1 - s.1);
                let steps: usize = if chord > 6.0 {
                    4
                } else if chord > 2.0 {
                    2
                } else {
                    1
                };
                let mut seg_start = (s.0, s.1);
                let mut seg_w0 = s.2;
                for step in 1..=steps {
                    let t = step as f32 / steps as f32;
                    let seg_end = quad_bezier((s.0, s.1), ctrl, (e.0, e.1), t);
                    let seg_w1 = s.2 + (e.2 - s.2) * t;
                    wet_dc.DrawLine(
                        at(seg_start.0, seg_start.1),
                        at(seg_end.0, seg_end.1),
                        wet_brush,
                        ((seg_w0 + seg_w1) * 0.5).max(0.5),
                        round,
                    );
                    seg_start = seg_end;
                    seg_w0 = seg_w1;
                }
            } else {
                wet_dc.DrawLine(
                    at(s.0, s.1),
                    at(e.0, e.1),
                    wet_brush,
                    ((s.2 + e.2) * 0.5).max(0.5),
                    round,
                );
            }
        }
        let res = wet_dc.EndDraw(None, None);
        wet_dc.SetTarget(None);
        res
    }
}

/// Pushes an antialiased circular geometric clip layer centered at `(cx, cy)` with `radius` pixels.
/// Must be paired with [`pop_clip`] when this returns `Ok(())`.
pub(crate) fn push_circle_clip(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    cx: f32,
    cy: f32,
    radius: f32,
) -> Result<()> {
    let ellipse = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: called inside NSH's active Direct2D draw pass; `geometricMask` is released right after `PushLayer`.
    unsafe {
        let mask: ID2D1Geometry = factory.CreateEllipseGeometry(&ellipse)?.cast()?;
        let mut params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F {
                left: cx - radius,
                top: cy - radius,
                right: cx + radius,
                bottom: cy + radius,
            },
            geometricMask: ManuallyDrop::new(Some(mask)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        dc.PushLayer(&params, None);
        ManuallyDrop::drop(&mut params.geometricMask);
    }
    Ok(())
}

/// Pops the most recent Direct2D clip layer pushed by [`push_circle_clip`].
pub(crate) fn pop_clip(dc: &ID2D1DeviceContext) {
    // SAFETY: paired with a preceding `PushLayer` inside NSH's active Direct2D draw pass.
    unsafe {
        dc.PopLayer();
    }
}

/// Builds a smooth unified Direct2D path geometry through `points` (`points.len() >= 2`), using
/// midpoint quadratic Bezier curves when three or more samples are present.
fn build_laser_centerline_path(
    factory: &ID2D1Factory1,
    points: &[(f32, f32)],
) -> Result<ID2D1PathGeometry> {
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    // SAFETY: creating and populating a Direct2D path geometry on the live factory.
    unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        sink.BeginFigure(at(points[0]), D2D1_FIGURE_BEGIN_HOLLOW);
        if points.len() == 2 {
            sink.AddLine(at(points[1]));
        } else {
            let first_mid = (
                (points[0].0 + points[1].0) * 0.5,
                (points[0].1 + points[1].1) * 0.5,
            );
            sink.AddLine(at(first_mid));
            for i in 1..points.len() - 1 {
                let ctrl = points[i];
                let next = points[i + 1];
                let mid = ((ctrl.0 + next.0) * 0.5, (ctrl.1 + next.1) * 0.5);
                let seg = D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: at(ctrl),
                    point2: at(mid),
                };
                sink.AddQuadraticBezier(&seg);
            }
            sink.AddLine(at(points[points.len() - 1]));
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        Ok(geometry.into())
    }
}

/// Draws a unified optical laser stroke in `Solid`, `Hollow`, or `Dot` mode.
///
/// - `Solid`: renders a single smooth `ID2D1PathGeometry` with round caps/joins so joins and
///   self-intersections never double-blend at translucent opacity.
/// - `Hollow`: widens outer and inner paths and subtracts the inner cutout via
///   `CombineWithGeometry(D2D1_COMBINE_MODE_EXCLUDE)` so text and equations stay readable inside
///   the beam and across self-intersections.
/// - `Dot`: fills a crisp circle at the latest point only.
pub(crate) fn draw_laser_stroke(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory1,
    round: &ID2D1StrokeStyle1,
    brush: &ID2D1SolidColorBrush,
    points: &[(f32, f32)],
    style: LaserStrokeStyle,
) -> Result<()> {
    let alpha = style.alpha.clamp(0.0, 1.0);
    let diameter = style.diameter_px;
    if points.is_empty() || alpha <= 0.0 || !diameter.is_finite() || diameter <= 0.0 {
        return Ok(());
    }
    let mut clean: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for &(x, y) in points {
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        if clean
            .last()
            .is_some_and(|&(lx, ly)| (x - lx).hypot(y - ly) < 0.1)
        {
            continue;
        }
        clean.push((x, y));
    }
    if clean.is_empty() {
        return Ok(());
    }
    let rgba = D2D1_COLOR_F {
        a: alpha,
        ..color(style.rgb)
    };
    let at = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
    let draw_result: Result<()> = (|| {
        // SAFETY: called inside NSH's active Direct2D draw pass with live COM objects.
        unsafe {
            brush.SetColor(&rgba);
            brush.SetOpacity(1.0);
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            if style.mode == LaserMode::Dot || clean.len() == 1 {
                let pt = match style.mode {
                    LaserMode::Dot => clean[clean.len() - 1],
                    LaserMode::Solid | LaserMode::Hollow => clean[0],
                };
                let radius = (diameter * 0.5).max(0.5);
                if style.mode == LaserMode::Hollow {
                    let rim = style.hollow_rim_px.clamp(0.5, radius * 2.0);
                    if diameter > rim * 2.0 + 0.25 {
                        let center_r = (radius - rim * 0.5).max(0.25);
                        let ellipse = D2D1_ELLIPSE {
                            point: at(pt),
                            radiusX: center_r,
                            radiusY: center_r,
                        };
                        dc.DrawEllipse(&ellipse, brush, rim, None::<&ID2D1StrokeStyle>);
                    } else {
                        let ellipse = D2D1_ELLIPSE {
                            point: at(pt),
                            radiusX: radius,
                            radiusY: radius,
                        };
                        dc.FillEllipse(&ellipse, brush);
                    }
                } else {
                    let ellipse = D2D1_ELLIPSE {
                        point: at(pt),
                        radiusX: radius,
                        radiusY: radius,
                    };
                    dc.FillEllipse(&ellipse, brush);
                }
                return Ok(());
            }

            let centerline = build_laser_centerline_path(factory, &clean)?;
            match style.mode {
                LaserMode::Solid => {
                    dc.DrawGeometry(&centerline, brush, diameter.max(0.5), round);
                }
                LaserMode::Hollow => {
                    let rim = style.hollow_rim_px.max(0.5);
                    let inner_width = diameter - rim * 2.0;
                    if inner_width <= 0.25 {
                        dc.DrawGeometry(&centerline, brush, diameter.max(0.5), round);
                    } else {
                        let outer_geom = factory.CreatePathGeometry()?;
                        {
                            let outer_sink = outer_geom.Open()?;
                            centerline.Widen(
                                diameter.max(0.5),
                                round,
                                None,
                                D2D1_DEFAULT_FLATTENING_TOLERANCE,
                                &outer_sink,
                            )?;
                            outer_sink.Close()?;
                        }
                        let inner_geom = factory.CreatePathGeometry()?;
                        {
                            let inner_sink = inner_geom.Open()?;
                            centerline.Widen(
                                inner_width,
                                round,
                                None,
                                D2D1_DEFAULT_FLATTENING_TOLERANCE,
                                &inner_sink,
                            )?;
                            inner_sink.Close()?;
                        }
                        let hollow_geom = factory.CreatePathGeometry()?;
                        {
                            let hollow_sink = hollow_geom.Open()?;
                            outer_geom.CombineWithGeometry(
                                &inner_geom,
                                D2D1_COMBINE_MODE_EXCLUDE,
                                None,
                                D2D1_DEFAULT_FLATTENING_TOLERANCE,
                                &hollow_sink,
                            )?;
                            hollow_sink.Close()?;
                        }
                        dc.FillGeometry(&hollow_geom, brush, None::<&ID2D1Brush>);
                    }
                }
                LaserMode::Dot => {}
            }
            Ok(())
        }
    })();
    // SAFETY: restoring default aliased mode on the live Direct2D draw pass.
    unsafe {
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    draw_result
}

/// Creates a radial gradient brush centered at `center` with `radius` and premultiplied `stops`.
fn create_radial_brush(
    dc: &ID2D1DeviceContext,
    center: (f32, f32),
    radius: f32,
    stops: &[D2D1_GRADIENT_STOP],
) -> Result<ID2D1RadialGradientBrush> {
    let radial_props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
        center: Vector2 {
            X: center.0,
            Y: center.1,
        },
        gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
        radiusX: radius,
        radiusY: radius,
    };
    let brush_props = D2D1_BRUSH_PROPERTIES {
        opacity: 1.0,
        transform: Matrix3x2::identity(),
    };
    // SAFETY: creating a gradient stop collection and radial gradient brush on live `dc`.
    unsafe {
        let collection = dc.CreateGradientStopCollection(
            stops,
            D2D1_COLOR_SPACE_SRGB,
            D2D1_COLOR_SPACE_SRGB,
            D2D1_BUFFER_PRECISION_8BPC_UNORM,
            D2D1_EXTEND_MODE_CLAMP,
            D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
        )?;
        dc.CreateRadialGradientBrush(&radial_props, Some(&brush_props), &collection)
    }
}

/// Renders the live optical radial-glow laser cursor at `style.center`.
///
/// - `Solid` / `Dot`: white-hot center transitioning into a saturated colored core and a soft
///   quadratic outer halo glow.
/// - `Hollow`: transparent center leaving underlying text sharp, encircled by a crisp glowing ring
///   with subtle specular inner rim and soft quadratic outer halo glow.
pub(crate) fn draw_laser_cursor(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    style: LaserCursorStyle,
) -> Result<()> {
    let (cx, cy) = style.center;
    if !(cx.is_finite()
        && cy.is_finite()
        && style.core_radius_px.is_finite()
        && style.core_radius_px > 0.0
        && style.glow_radius_px.is_finite()
        && style.glow_radius_px > 0.0)
    {
        return Ok(());
    }
    let core_r = style.core_radius_px;
    let glow_r = style.glow_radius_px.max(core_r * 1.5);
    let c = color(style.rgb);
    let tinted = |alpha: f32| D2D1_COLOR_F { a: alpha, ..c };
    let core_pos = (core_r / glow_r).clamp(0.05, 0.90);
    let span = 1.0 - core_pos;

    let draw_result: Result<()> = (|| match style.mode {
        LaserMode::Solid | LaserMode::Dot => {
            let halo_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: tinted(0.45),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos,
                    color: tinted(0.45),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.25,
                    color: tinted(0.253),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.50,
                    color: tinted(0.1125),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.75,
                    color: tinted(0.028),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: tinted(0.0),
                },
            ];
            let core_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.28,
                    color: D2D1_COLOR_F {
                        r: 0.6 + 0.4 * c.r,
                        g: 0.6 + 0.4 * c.g,
                        b: 0.6 + 0.4 * c.b,
                        a: 1.0,
                    },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.50,
                    color: tinted(1.0),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.90,
                    color: tinted(0.98),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: tinted(0.80),
                },
            ];
            let halo_brush = create_radial_brush(dc, (cx, cy), glow_r, &halo_stops)?;
            let core_brush = create_radial_brush(dc, (cx, cy), core_r, &core_stops)?;
            let glow_ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: glow_r,
                radiusY: glow_r,
            };
            let core_ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: core_r,
                radiusY: core_r,
            };
            // SAFETY: called inside NSH's active Direct2D draw pass with live radial brushes.
            unsafe {
                dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                dc.FillEllipse(&glow_ellipse, &halo_brush);
                dc.FillEllipse(&core_ellipse, &core_brush);
            }
            Ok(())
        }
        LaserMode::Hollow => {
            let inner_cut = (core_r * 0.55 / glow_r).clamp(0.02, (core_pos - 0.02).max(0.02));
            let halo_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: tinted(0.0),
                },
                D2D1_GRADIENT_STOP {
                    position: inner_cut,
                    color: tinted(0.0),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos,
                    color: tinted(0.42),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.25,
                    color: tinted(0.236),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.50,
                    color: tinted(0.105),
                },
                D2D1_GRADIENT_STOP {
                    position: core_pos + span * 0.75,
                    color: tinted(0.026),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: tinted(0.0),
                },
            ];
            let halo_brush = create_radial_brush(dc, (cx, cy), glow_r, &halo_stops)?;
            let glow_ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: glow_r,
                radiusY: glow_r,
            };
            let ring_w = (core_r * 0.45).max(1.25);
            let ring_r = (core_r - ring_w * 0.5).max(0.75);
            let ring_ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: ring_r,
                radiusY: ring_r,
            };
            let ring_color = tinted(0.96);
            let spec_color = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.65,
            };
            // SAFETY: called inside NSH's active Direct2D draw pass with live brushes.
            unsafe {
                dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                dc.FillEllipse(&glow_ellipse, &halo_brush);
                brush.SetColor(&ring_color);
                brush.SetOpacity(1.0);
                dc.DrawEllipse(&ring_ellipse, brush, ring_w, None::<&ID2D1StrokeStyle>);
                brush.SetColor(&spec_color);
                dc.DrawEllipse(
                    &ring_ellipse,
                    brush,
                    (ring_w * 0.26).clamp(0.6, 1.4),
                    None::<&ID2D1StrokeStyle>,
                );
            }
            Ok(())
        }
    })();
    // SAFETY: restoring default aliased mode on the live Direct2D draw pass.
    unsafe {
        dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    draw_result
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ecclesia_mupdf::{Background, Document, Matrix};
    use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2U, D2D_RECT_U};
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
        D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_MAP_OPTIONS_READ,
        D2D1CreateFactory,
    };
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;

    use super::*;

    fn create_test_dc() -> ID2D1DeviceContext {
        let make = |driver: D3D_DRIVER_TYPE| -> Result<ID3D11Device> {
            let mut dev = None;
            // SAFETY: test Direct3D 11 device creation.
            unsafe {
                D3D11CreateDevice(
                    None,
                    driver,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    None,
                )?;
            }
            Ok(dev.expect("D3D11CreateDevice returned a device"))
        };
        let d3d = make(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| make(D3D_DRIVER_TYPE_WARP))
            .expect("d3d11 device");
        let dxgi: IDXGIDevice = d3d.cast().expect("dxgi device");
        // SAFETY: creating a Direct2D factory, device, and device context for the test.
        unsafe {
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("d2d factory");
            factory
                .CreateDevice(&dxgi)
                .expect("d2d device")
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("d2d dc")
        }
    }

    #[test]
    fn pixel_transform_maps_physical_pixels_to_dips() {
        // 150% DPI (scale = 1.5), view translated to DIP (200, 80).
        let prev = Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 200.0,
            M32: 80.0,
        };
        let m = pixel_transform(&prev, 1.5, 1.5);
        // Physical pixel (300, 150) -> local DIP (200, 100) -> target DIP (400, 180) -> target pixel (600, 270).
        let (px, py) = (300.0_f32, 150.0_f32);
        let tx = px * m.M11 + py * m.M21 + m.M31;
        let ty = px * m.M12 + py * m.M22 + m.M32;
        assert!((tx - 400.0).abs() < 1e-4, "expected tx=400, got {tx}");
        assert!((ty - 180.0).abs() < 1e-4, "expected ty=180, got {ty}");

        // Non-uniform scale + rotation in `prev`: verify exact equivalence with `S(1/sx, 1/sy) * prev`.
        let rot = Matrix3x2 {
            M11: 0.0,
            M12: 1.0,
            M21: -1.0,
            M22: 0.0,
            M31: 50.0,
            M32: 25.0,
        };
        let mr = pixel_transform(&rot, 2.0, 1.25);
        let (px, py) = (100.0_f32, 50.0_f32);
        let (lx, ly) = (px / 2.0, py / 1.25);
        let expected_x = lx * rot.M11 + ly * rot.M21 + rot.M31;
        let expected_y = lx * rot.M12 + ly * rot.M22 + rot.M32;
        let got_x = px * mr.M11 + py * mr.M21 + mr.M31;
        let got_y = px * mr.M12 + py * mr.M22 + mr.M32;
        assert!((got_x - expected_x).abs() < 1e-4);
        assert!((got_y - expected_y).abs() < 1e-4);
    }

    #[test]
    fn direct2d_offscreen_target_renders_real_pdf_pages() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let dc = create_test_dc();
        let (_factory, _round) = factory_and_round(&dc).expect("factory_and_round");

        let (target_w, target_h) = (900_u32, 700_u32);
        let scale = 1.5_f32;
        let dpi = 96.0 * scale;
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let read_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let size = D2D_SIZE_U {
            width: target_w,
            height: target_h,
        };
        // SAFETY: creating offscreen Direct2D target and CPU-readable staging bitmap on `dc`.
        let (target, read) = unsafe {
            let target = dc
                .CreateBitmap(size, None, 0, &target_props)
                .expect("target bitmap");
            let read = dc
                .CreateBitmap(size, None, 0, &read_props)
                .expect("read bitmap");
            dc.SetDpi(dpi, dpi);
            dc.SetTarget(&target);
            (target, read)
        };

        let shell_bg = 0x112233_u32;
        let canvas_bg = 0xd9d9d9_u32;
        let (canvas_x, canvas_y, canvas_w, canvas_h) = (100_u32, 50_u32, 600_u32, 600_u32);

        for name in ["zlib-manual.pdf", "base14-outline-annot.pdf"] {
            let doc = Document::open(corpus.join(name)).expect("open pdf");
            let page = doc.load_page(0).expect("load page 0");
            let bounds = page.bounds().expect("bounds");
            let zoom = (560.0 / (bounds.x1 - bounds.x0).max(1.0))
                .min(560.0 / (bounds.y1 - bounds.y0).max(1.0));
            let pixmap = page
                .render(&Matrix::scale(zoom, zoom), Background::White)
                .expect("render pixmap");
            let (pw, ph) = (pixmap.width(), pixmap.height());
            let n = pixmap.components();
            let stride = pixmap.stride();
            let mut bgra = Vec::with_capacity(pw as usize * ph as usize * 4);
            for row in pixmap.samples().chunks_exact(stride).take(ph as usize) {
                for px in row[..pw as usize * n].chunks_exact(n) {
                    bgra.extend_from_slice(&[px[2], px[1], px[0], 0xff]);
                }
            }

            // Simulate NSH's active Direct2D draw pass: surrounding window shell + translated canvas.
            let prev = Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: canvas_x as f32 / scale,
                M32: canvas_y as f32 / scale,
            };
            // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
            unsafe {
                dc.BeginDraw();
                dc.SetTransform(&Matrix3x2::identity());
                let shell_color = color(shell_bg);
                dc.Clear(Some(&shell_color));

                let px_xform = pixel_transform(&prev, scale, scale);
                dc.SetTransform(&px_xform);
                dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);

                let full = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: canvas_w as f32,
                    bottom: canvas_h as f32,
                };
                let brush = dc
                    .CreateSolidColorBrush(&color(0), None)
                    .expect("test brush");
                fill(&dc, &brush, &full, canvas_bg);
                let tile = bitmap(&dc, pw, ph, &bgra).expect("upload bitmap inside draw");
                let dest = D2D_RECT_F {
                    left: 20.0,
                    top: 20.0,
                    right: 20.0 + pw as f32,
                    bottom: 20.0 + ph as f32,
                };
                draw_bitmap(&dc, &tile, &dest, 1.0);
                dc.SetTransform(&prev);
                dc.EndDraw(None, None).expect("EndDraw");
            }

            let copy_rect = D2D_RECT_U {
                left: 0,
                top: 0,
                right: target_w,
                bottom: target_h,
            };
            // SAFETY: copying offscreen target to CPU-readable staging bitmap and reading pixels.
            let (outside_rgb, paper, ink) = unsafe {
                read.CopyFromBitmap(
                    Some(&D2D_POINT_2U { x: 0, y: 0 }),
                    &target,
                    Some(&copy_rect),
                )
                .expect("CopyFromBitmap");
                let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
                let pitch = mapped.pitch as usize;
                let bytes = std::slice::from_raw_parts(mapped.bits, pitch * target_h as usize);

                // Verify pixel (10, 10) outside the canvas rect remained untouched shell colour.
                let out_off = 10 * pitch + 10 * 4;
                let outside_rgb = (u32::from(bytes[out_off + 2]) << 16)
                    | (u32::from(bytes[out_off + 1]) << 8)
                    | u32::from(bytes[out_off]);

                let bg_r = ((canvas_bg >> 16) & 0xff) as u8;
                let bg_g = ((canvas_bg >> 8) & 0xff) as u8;
                let bg_b = (canvas_bg & 0xff) as u8;
                let mut paper = 0usize;
                let mut ink = 0usize;
                for y in canvas_y..(canvas_y + canvas_h) {
                    let row =
                        &bytes[y as usize * pitch..y as usize * pitch + target_w as usize * 4];
                    for x in canvas_x..(canvas_x + canvas_w) {
                        let off = x as usize * 4;
                        let (b, g, r) = (row[off], row[off + 1], row[off + 2]);
                        if r > 245 && g > 245 && b > 245 {
                            paper += 1;
                        } else if (r, g, b) != (bg_r, bg_g, bg_b) {
                            ink += 1;
                        }
                    }
                }
                read.Unmap().expect("Unmap");
                (outside_rgb, paper, ink)
            };

            assert_eq!(
                outside_rgb, shell_bg,
                "{name}: canvas background fill must never overwrite surrounding NSH window shell"
            );
            assert!(
                paper > 10_000,
                "{name}: expected white page area in Direct2D target, got {paper} paper px"
            );
            assert!(
                ink > 200,
                "{name}: expected rendered PDF ink pixels in Direct2D target, got {ink} ink px"
            );
        }
    }

    #[test]
    fn rounded_triangle_vertices_match_direction() {
        let dest = D2D_RECT_F {
            left: 10.0,
            top: 20.0,
            right: 20.0,
            bottom: 26.0,
        };
        assert_eq!(
            rounded_triangle_vertices(&dest, TriangleDirection::Up),
            [(15.0, 20.0), (20.0, 26.0), (10.0, 26.0)]
        );
        assert_eq!(
            rounded_triangle_vertices(&dest, TriangleDirection::Down),
            [(10.0, 20.0), (20.0, 20.0), (15.0, 26.0)]
        );
    }

    #[test]
    fn rounded_triangle_renders_both_directions() {
        let dc = create_test_dc();
        let (factory, _round) = factory_and_round(&dc).expect("factory_and_round");
        let (w, h) = (32_u32, 32_u32);
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let read_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: creating offscreen target and staging bitmaps on the test device context.
        let (target, read) = unsafe {
            let target = dc
                .CreateBitmap(size, None, 0, &target_props)
                .expect("target bitmap");
            let read = dc
                .CreateBitmap(size, None, 0, &read_props)
                .expect("read bitmap");
            dc.SetDpi(96.0, 96.0);
            dc.SetTarget(&target);
            (target, read)
        };

        let bg_rgb = 0xffffff_u32;
        let tri_rgb = 0x707070_u32;
        let dest = D2D_RECT_F {
            left: 8.0,
            top: 10.0,
            right: 24.0,
            bottom: 22.0,
        };
        let empty = D2D_RECT_F {
            left: 8.0,
            top: 10.0,
            right: 8.0,
            bottom: 10.0,
        };
        let copy_rect = D2D_RECT_U {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };

        // SAFETY: creating reusable solid color brush for the test device context.
        let brush = unsafe {
            dc.CreateSolidColorBrush(&color(0), None)
                .expect("test brush")
        };
        for direction in [
            TriangleDirection::Up,
            TriangleDirection::Down,
            TriangleDirection::Left,
            TriangleDirection::Right,
        ] {
            // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
            unsafe {
                dc.BeginDraw();
                let clear = color(bg_rgb);
                dc.Clear(Some(&clear));
                rounded_triangle(&dc, &factory, &brush, &empty, direction, 2.0, tri_rgb)
                    .expect("empty rounded_triangle");
                rounded_triangle(&dc, &factory, &brush, &dest, direction, 2.5, tri_rgb)
                    .expect("rounded_triangle");
                dc.EndDraw(None, None).expect("EndDraw");
            }

            // SAFETY: copying target to CPU-readable staging bitmap and inspecting BGRA pixels.
            let (corner_rgb, drawn_pixels) = unsafe {
                read.CopyFromBitmap(
                    Some(&D2D_POINT_2U { x: 0, y: 0 }),
                    &target,
                    Some(&copy_rect),
                )
                .expect("CopyFromBitmap");
                let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
                let pitch = mapped.pitch as usize;
                let bytes = std::slice::from_raw_parts(mapped.bits, pitch * h as usize);
                let corner_rgb =
                    (u32::from(bytes[2]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[0]);
                let mut drawn = 0usize;
                for y in 0..h as usize {
                    let row = &bytes[y * pitch..y * pitch + w as usize * 4];
                    for px in row.as_chunks::<4>().0 {
                        if px[0] != 0xff || px[1] != 0xff || px[2] != 0xff {
                            drawn += 1;
                        }
                    }
                }
                read.Unmap().expect("Unmap");
                (corner_rgb, drawn)
            };

            assert_eq!(
                corner_rgb, bg_rgb,
                "{direction:?}: corner outside triangle rect must remain background"
            );
            assert!(
                drawn_pixels > 20,
                "{direction:?}: expected rendered triangle pixels, got {drawn_pixels}"
            );
        }
    }

    #[test]
    fn draw_text_renders_visible_pixels_in_target_rect() {
        let dc = create_test_dc();
        let (w, h) = (128u32, 40u32);
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let read_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: creating offscreen D2D1 bitmaps on our test device context.
        let (target, read) = unsafe {
            let t = dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    None,
                    0,
                    &target_props,
                )
                .expect("target bitmap");
            let r = dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    None,
                    0,
                    &read_props,
                )
                .expect("readback bitmap");
            dc.SetTarget(&t);
            (t, r)
        };
        let dest = D2D_RECT_F {
            left: 8.0,
            top: 6.0,
            right: 120.0,
            bottom: 34.0,
        };
        let format = create_text_format(14.0, TextAlign::Right).expect("text format");
        // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
        unsafe {
            let brush = dc
                .CreateSolidColorBrush(&color(0), None)
                .expect("test brush");
            dc.BeginDraw();
            let clear = color(0xff_ffff);
            dc.Clear(Some(&clear));
            draw_text(&dc, &brush, &format, &dest, "18/320", 0x27272a, 0.85);
            dc.EndDraw(None, None).expect("EndDraw");
        }
        let copy_rect = D2D_RECT_U {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // SAFETY: copying target to CPU-readable staging bitmap and counting ink pixels.
        let drawn_pixels = unsafe {
            read.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &target,
                Some(&copy_rect),
            )
            .expect("CopyFromBitmap");
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
            let pitch = mapped.pitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.bits, pitch * h as usize);
            let mut drawn = 0usize;
            for y in 0..h as usize {
                let row = &bytes[y * pitch..y * pitch + w as usize * 4];
                for px in row.as_chunks::<4>().0 {
                    if px[0] != 0xff || px[1] != 0xff || px[2] != 0xff {
                        drawn += 1;
                    }
                }
            }
            read.Unmap().expect("Unmap");
            drawn
        };
        assert!(
            drawn_pixels > 40,
            "expected DirectWrite text pixels, got {drawn_pixels}"
        );
    }

    #[test]
    fn pen_pointer_primitives_render_visible_pixels() {
        let dc = create_test_dc();
        let (factory, round) = factory_and_round(&dc).expect("factory_and_round");
        let (w, h) = (64u32, 64u32);
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let read_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: creating offscreen target and staging bitmaps on the test device context.
        let (target, read, brush) = unsafe {
            let t = dc
                .CreateBitmap(size, None, 0, &target_props)
                .expect("target bitmap");
            let r = dc
                .CreateBitmap(size, None, 0, &read_props)
                .expect("read bitmap");
            let b = dc
                .CreateSolidColorBrush(&color(0), None)
                .expect("test brush");
            dc.SetDpi(96.0, 96.0);
            dc.SetTarget(&t);
            (t, r, b)
        };
        let paint = SolidPaint {
            rgb: 0x1d_4ed8,
            alpha: 0.95,
        };
        // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
        unsafe {
            dc.BeginDraw();
            let clear = color(0xff_ffff);
            dc.Clear(Some(&clear));
            fill_circle(&dc, &brush, (f32::NAN, 10.0), 4.0, paint);
            fill_circle(&dc, &brush, (16.0, 16.0), 5.0, paint);
            stroke_circle(&dc, &brush, (44.0, 16.0), 8.0, 2.0, paint);
            stroke_segment(
                &dc,
                &round,
                &brush,
                [(10.0, 44.0), (28.0, 44.0)],
                2.0,
                paint,
            );
            fill_polygon(
                &dc,
                &factory,
                &brush,
                &[(38.0, 52.0), (48.0, 36.0), (56.0, 48.0)],
                paint,
            )
            .expect("fill_polygon");
            dc.EndDraw(None, None).expect("EndDraw");
        }
        let copy_rect = D2D_RECT_U {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // SAFETY: copying offscreen target to CPU-readable staging bitmap and counting pixels.
        let drawn_pixels = unsafe {
            read.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &target,
                Some(&copy_rect),
            )
            .expect("CopyFromBitmap");
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
            let pitch = mapped.pitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.bits, pitch * h as usize);
            let mut drawn = 0usize;
            for y in 0..h as usize {
                let row = &bytes[y * pitch..y * pitch + w as usize * 4];
                for px in row.as_chunks::<4>().0 {
                    if px[0] != 0xff || px[1] != 0xff || px[2] != 0xff {
                        drawn += 1;
                    }
                }
            }
            read.Unmap().expect("Unmap");
            drawn
        };
        assert!(
            drawn_pixels > 120,
            "expected pen pointer primitives to draw >120 pixels, got {drawn_pixels}"
        );
    }

    #[test]
    fn laser_stroke_hollow_cutout_and_optical_cursor_render_cleanly() {
        let dc = create_test_dc();
        let (factory, round) = factory_and_round(&dc).expect("factory_and_round");
        let (w, h) = (96u32, 96u32);
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let read_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: creating offscreen target and staging bitmaps on the test device context.
        let (target, read, brush) = unsafe {
            let t = dc
                .CreateBitmap(size, None, 0, &target_props)
                .expect("target bitmap");
            let r = dc
                .CreateBitmap(size, None, 0, &read_props)
                .expect("read bitmap");
            let b = dc
                .CreateSolidColorBrush(&color(0), None)
                .expect("test brush");
            dc.SetDpi(96.0, 96.0);
            dc.SetTarget(&t);
            (t, r, b)
        };
        let copy_rect = D2D_RECT_U {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };

        // 1. Hollow polyline across center (y = 48): outer rim pixels draw red while exact center
        // pixel along the beam axis stays white paper!
        let hollow_style = LaserStrokeStyle {
            mode: LaserMode::Hollow,
            rgb: 0xf4_4336,
            alpha: 230.0 / 255.0,
            diameter_px: 16.0,
            hollow_rim_px: 3.0,
        };
        // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
        unsafe {
            dc.BeginDraw();
            let clear = color(0xff_ffff);
            dc.Clear(Some(&clear));
            draw_laser_stroke(
                &dc,
                &factory,
                &round,
                &brush,
                &[(16.0, 48.0), (48.0, 48.0), (80.0, 48.0)],
                hollow_style,
            )
            .expect("hollow draw_laser_stroke");
            dc.EndDraw(None, None).expect("EndDraw");
        }
        // SAFETY: reading rendered BGRA pixels from CPU-readable staging bitmap.
        let (center_px, rim_px) = unsafe {
            read.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &target,
                Some(&copy_rect),
            )
            .expect("CopyFromBitmap");
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
            let pitch = mapped.pitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.bits, pitch * h as usize);
            let sample = |x: usize, y: usize| -> (u8, u8, u8) {
                let off = y * pitch + x * 4;
                (bytes[off + 2], bytes[off + 1], bytes[off])
            };
            let center_px = sample(48, 48);
            let rim_px = sample(48, 41);
            read.Unmap().expect("Unmap");
            (center_px, rim_px)
        };
        assert_eq!(
            center_px,
            (255, 255, 255),
            "hollow beam interior must stay transparent white paper"
        );
        assert!(
            rim_px.0 > 200 && rim_px.1 < 120,
            "hollow beam rim must render red tint, got {rim_px:?}"
        );

        // 2. Hollow optical cursor keeps exact center transparent while rendering a glowing ring;
        // Solid cursor renders a luminous white-hot center + colored halo.
        let hollow_cursor = LaserCursorStyle {
            center: (48.0, 48.0),
            mode: LaserMode::Hollow,
            rgb: 0x21_96f3,
            core_radius_px: 10.0,
            glow_radius_px: 30.0,
        };
        // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
        unsafe {
            dc.BeginDraw();
            let clear = color(0xff_ffff);
            dc.Clear(Some(&clear));
            draw_laser_cursor(&dc, &brush, hollow_cursor).expect("hollow draw_laser_cursor");
            dc.EndDraw(None, None).expect("EndDraw");
        }
        // SAFETY: reading rendered BGRA pixels from CPU-readable staging bitmap.
        let (cursor_center, cursor_ring) = unsafe {
            read.CopyFromBitmap(
                Some(&D2D_POINT_2U { x: 0, y: 0 }),
                &target,
                Some(&copy_rect),
            )
            .expect("CopyFromBitmap");
            let mapped = read.Map(D2D1_MAP_OPTIONS_READ).expect("Map");
            let pitch = mapped.pitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.bits, pitch * h as usize);
            let sample = |x: usize, y: usize| -> (u8, u8, u8) {
                let off = y * pitch + x * 4;
                (bytes[off + 2], bytes[off + 1], bytes[off])
            };
            let center = sample(48, 48);
            let ring = sample(48, 39);
            read.Unmap().expect("Unmap");
            (center, ring)
        };
        assert_eq!(
            cursor_center,
            (255, 255, 255),
            "hollow optical cursor center must stay transparent"
        );
        assert!(
            cursor_ring.2 > 180 && cursor_ring.2 > cursor_ring.0 + 40,
            "hollow optical cursor ring must render blue glow, got {cursor_ring:?}"
        );

        // 3. Solid optical cursor + Solid & Dot strokes succeed cleanly.
        // SAFETY: Direct2D draw pass onto our offscreen `target` bitmap.
        unsafe {
            dc.BeginDraw();
            let clear = color(0xff_ffff);
            dc.Clear(Some(&clear));
            draw_laser_stroke(
                &dc,
                &factory,
                &round,
                &brush,
                &[(12.0, 20.0), (40.0, 30.0), (70.0, 24.0)],
                LaserStrokeStyle {
                    mode: LaserMode::Solid,
                    rgb: 0x4c_af50,
                    alpha: 230.0 / 255.0,
                    diameter_px: 10.0,
                    hollow_rim_px: 2.2,
                },
            )
            .expect("solid draw_laser_stroke");
            draw_laser_stroke(
                &dc,
                &factory,
                &round,
                &brush,
                &[(24.0, 72.0)],
                LaserStrokeStyle {
                    mode: LaserMode::Dot,
                    rgb: 0xff_c107,
                    alpha: 230.0 / 255.0,
                    diameter_px: 12.0,
                    hollow_rim_px: 2.6,
                },
            )
            .expect("dot draw_laser_stroke");
            draw_laser_cursor(
                &dc,
                &brush,
                LaserCursorStyle {
                    center: (68.0, 68.0),
                    mode: LaserMode::Solid,
                    rgb: 0xf4_4336,
                    core_radius_px: 6.0,
                    glow_radius_px: 18.0,
                },
            )
            .expect("solid draw_laser_cursor");
            dc.EndDraw(None, None).expect("EndDraw");
        }
    }
}
