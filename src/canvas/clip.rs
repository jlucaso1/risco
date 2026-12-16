use super::{Canvas, Point, Rect, Transform2D};
use crate::{Color, DrawResult, Vertex};

#[cfg(feature = "textures")]
mod image;
#[cfg(feature = "textures")]
pub use image::TextureCanvas;

/// Axis-aligned clip bounds in pixel space. `None` is an empty clip that
/// draws nothing. Bounds stay normalized and finite.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Bounds {
    #[cfg(any(feature = "text", feature = "textures"))]
    const ALL: Self = Self {
        left: f32::MIN,
        top: f32::MIN,
        right: f32::MAX,
        bottom: f32::MAX,
    };

    fn from_rect(rect: Rect) -> Option<Self> {
        let x = rect.origin.x;
        let y = rect.origin.y;
        let (x2, y2) = (x + rect.size.width, y + rect.size.height);
        if !(x.is_finite() && y.is_finite() && x2.is_finite() && y2.is_finite()) {
            return None;
        }
        normalized(x.min(x2), y.min(y2), x.max(x2), y.max(y2))
    }

    fn intersect(self, other: Option<Self>) -> Option<Self> {
        let other = other?;
        normalized(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        )
    }

    #[cfg(test)]
    fn contains(self, p: Point) -> bool {
        p.x >= self.left && p.x <= self.right && p.y >= self.top && p.y <= self.bottom
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Inside,
    Outside,
    Partial,
}

/// Classifies by bounding box. Boundary points count as inside and never as
/// outside, matching the old per-point checks. Callers pass finite points.
fn classify(points: &[Point], bounds: Bounds) -> Class {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
    );
    for p in points {
        if p.x < min_x {
            min_x = p.x;
        }
        if p.x > max_x {
            max_x = p.x;
        }
        if p.y < min_y {
            min_y = p.y;
        }
        if p.y > max_y {
            max_y = p.y;
        }
    }
    if min_x >= bounds.left
        && max_x <= bounds.right
        && min_y >= bounds.top
        && max_y <= bounds.bottom
    {
        Class::Inside
    } else if max_x < bounds.left
        || min_x > bounds.right
        || max_y < bounds.top
        || min_y > bounds.bottom
    {
        Class::Outside
    } else {
        Class::Partial
    }
}

fn vertex(p: Point, color: Color) -> Vertex {
    Vertex::new([p.x, p.y, 0.], color)
}

fn normalized(left: f32, top: f32, right: f32, bottom: f32) -> Option<Bounds> {
    (right > left && bottom > top).then_some(Bounds {
        left,
        top,
        right,
        bottom,
    })
}

fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

/// A borrowed canvas that clips drawing to a rectangle in pixel space.
///
/// Create one with [`Canvas::clipped`]. Geometry is clipped after any local
/// transform has produced pixel coordinates. Nesting `clipped` calls
/// intersects the rectangles. Dropping the borrow restores the parent.
///
/// A rectangle with a negative width or height covers the span between its
/// corners. An empty rectangle, or one with a non-finite coordinate, clips
/// everything away. A primitive with any non-finite point after
/// transformation returns `Error::InvalidGeometry`
/// and leaves the batch unchanged. Degenerate pieces from clipping are
/// omitted. The view has no `track_rect`, because a clipped rectangle no
/// longer has the six vertices that `Batch::set_width` edits.
pub struct Clipped<'a> {
    canvas: Canvas<'a>,
    clip: Option<Bounds>,
    transform: Transform2D,
}

impl Canvas<'_> {
    /// Clip drawing to `rect` in pixel space for the lifetime of the borrow.
    pub fn clipped(&mut self, rect: Rect) -> Clipped<'_> {
        Clipped {
            canvas: Canvas { batch: self.batch },
            clip: Bounds::from_rect(rect),
            transform: Transform2D::IDENTITY,
        }
    }
}

impl super::Transformed<'_> {
    /// Intersect local drawing with a clip expressed in destination pixels.
    pub fn clipped(&mut self, rect: Rect) -> Clipped<'_> {
        Clipped {
            canvas: self.batch.canvas(),
            clip: Bounds::from_rect(rect),
            transform: self.transform,
        }
    }

    #[cfg(feature = "text")]
    /// Draw bitmap text in local coordinates, returning its untransformed size.
    pub fn text(
        &mut self,
        font: &crate::BitmapFont<'_>,
        text: &str,
        origin: Point,
        scale: f32,
        color: Color,
    ) -> DrawResult<crate::Size> {
        Clipped {
            canvas: self.batch.canvas(),
            clip: Some(Bounds::ALL),
            transform: self.transform,
        }
        .text(font, text, origin, scale, color)
    }
}

#[cfg(feature = "text")]
impl Canvas<'_> {
    /// Draw bitmap text at a local origin, with one cell per scale unit.
    pub fn text(
        &mut self,
        font: &crate::BitmapFont<'_>,
        text: &str,
        origin: Point,
        scale: f32,
        color: Color,
    ) -> DrawResult<crate::Size> {
        font.draw(self.batch, text, origin.x, origin.y, scale, color)
    }
}

#[cfg(feature = "text")]
impl Clipped<'_> {
    /// Draw bitmap text under this transform and clip. The returned size is local.
    pub fn text(
        &mut self,
        font: &crate::BitmapFont<'_>,
        text: &str,
        origin: Point,
        scale: f32,
        color: Color,
    ) -> DrawResult<crate::Size> {
        let size = font.measure(text, scale)?;
        super::check_rect(Rect { origin, size })?;
        if self.clip.is_none() {
            return Ok(size);
        }
        let start = self.canvas.batch.vertices.len();
        if let Err(error) = font.runs(text, origin, scale, |r| self.rect(r, color)) {
            // Only appends occurred. Leave the original retention and handles intact.
            self.canvas.batch.vertices.truncate(start);
            return Err(error);
        }
        Ok(size)
    }
}

impl Clipped<'_> {
    /// Transform the points, clip the triangle to the current bounds and
    /// append the visible pieces. A non-finite transformed point returns
    /// `InvalidGeometry` and appends nothing.
    pub fn triangle(&mut self, points: [Point; 3], color: Color) -> DrawResult {
        let points = points.map(|p| self.transform.apply(p));
        super::check_points(&points)?;
        let Some(bounds) = self.clip else {
            return Ok(());
        };
        match classify(&points, bounds) {
            Class::Inside => self.canvas.batch.triangle(points.map(|p| vertex(p, color))),
            Class::Outside => Ok(()),
            Class::Partial => {
                let mut out = [[Point::default(); 3]; MAX_PRIMITIVE];
                let len = clip_triangle_partial(points, bounds, &mut out);
                self.append(&out, len, color)
            }
        }
    }

    /// Transform the points, clip the quad to the current bounds and append
    /// the visible pieces. A non-finite transformed point returns
    /// `InvalidGeometry` and appends nothing.
    pub fn quad(&mut self, points: [Point; 4], color: Color) -> DrawResult {
        let points = points.map(|p| self.transform.apply(p));
        super::check_points(&points)?;
        let Some(bounds) = self.clip else {
            return Ok(());
        };
        match classify(&points, bounds) {
            Class::Inside => self.canvas.batch.quad(points.map(|p| vertex(p, color))),
            Class::Outside => Ok(()),
            Class::Partial => {
                let [a, b, c, d] = points;
                self.draw(&[[a, b, c], [a, c, d]], color)
            }
        }
    }

    #[inline]
    /// Draw a rectangle through the transform and the clip. Size rules match
    /// [`Canvas::rect`].
    pub fn rect(&mut self, r: Rect, color: Color) -> DrawResult {
        self.quad(r.checked_corners()?, color)
    }

    fn draw(&mut self, tris: &[[Point; 3]], color: Color) -> DrawResult {
        let Some(bounds) = self.clip else {
            return Ok(());
        };
        let mut out = [[Point::default(); 3]; MAX_PRIMITIVE];
        let mut len = 0;
        for tri in tris {
            len += clip_triangle(*tri, bounds, &mut out[len..]);
        }
        self.append(&out, len, color)
    }

    // One bulk append, so a failed allocation leaves the batch intact.
    fn append(&mut self, out: &[[Point; 3]], len: usize, color: Color) -> DrawResult {
        if len == 0 {
            return Ok(());
        }
        let mut verts = [[Vertex::default(); 3]; MAX_PRIMITIVE];
        for (i, tri) in out[..len].iter().enumerate() {
            verts[i] = tri.map(|p| vertex(p, color));
        }
        self.canvas.batch.triangles(&verts[..len])
    }

    fn rebased(&mut self, clip: Option<Bounds>, transform: Transform2D) -> Clipped<'_> {
        Clipped {
            canvas: Canvas {
                batch: self.canvas.batch,
            },
            clip,
            transform,
        }
    }

    /// Intersect the current clip rectangle with `rect` in pixel space.
    pub fn clipped(&mut self, rect: Rect) -> Clipped<'_> {
        let clip = self.clip.and_then(|c| c.intersect(Bounds::from_rect(rect)));
        self.rebased(clip, self.transform)
    }

    /// Nest a local transform inside this view. Clipping still happens in
    /// pixel space after transformation.
    pub fn transformed(&mut self, local: Transform2D) -> Clipped<'_> {
        self.rebased(self.clip, self.transform.compose(local))
    }

    /// Nest a translation inside this view. Clipping still happens in pixel
    /// space after transformation.
    pub fn translated(&mut self, x: f32, y: f32) -> Clipped<'_> {
        self.transformed(Transform2D {
            translation: pt(x, y),
            ..Transform2D::IDENTITY
        })
    }
}

// A clipped triangle has at most 7 vertices, so its fan has at most 5
// triangles. A quad clips as its two triangles, for at most 10. The slice
// indexing below panics if that invariant ever breaks instead of dropping
// output silently.
const MAX_PRIMITIVE: usize = 10;

fn clip_triangle(tri: [Point; 3], bounds: Bounds, out: &mut [[Point; 3]]) -> usize {
    match classify(&tri, bounds) {
        Class::Inside => {
            out[0] = tri;
            1
        }
        Class::Outside => 0,
        Class::Partial => clip_triangle_partial(tri, bounds, out),
    }
}

trait ClipPoint: Copy + Default {
    fn point(self) -> Point;
    fn crossing(self, other: Self, t: f64, point: Point) -> Self;
}

impl ClipPoint for Point {
    fn point(self) -> Point {
        self
    }
    fn crossing(self, _: Self, _: f64, point: Point) -> Self {
        point
    }
}

/// Clips a triangle already classified as partial. Each plane adds at most
/// one vertex, so 8 slots suffice. Seeding through `emit` removes duplicate
/// corners, which makes skipping a non-cutting plane exact.
fn clip_triangle_partial<P: ClipPoint>(tri: [P; 3], bounds: Bounds, out: &mut [[P; 3]]) -> usize {
    let mut src = [P::default(); 8];
    let mut dst = [P::default(); 8];
    let mut src_len = 0usize;
    for p in tri {
        emit(&mut src, &mut src_len, p);
    }
    if src_len > 1 && src[0].point() == src[src_len - 1].point() {
        src_len -= 1;
    }
    for (axis, bound, above) in [
        (0usize, bounds.left, true),
        (0, bounds.right, false),
        (1, bounds.top, true),
        (1, bounds.bottom, false),
    ] {
        if src_len == 0 {
            break;
        }
        if src[..src_len]
            .iter()
            .all(|p| inside(coord(*p, axis), bound, above))
        {
            continue;
        }
        let mut dst_len = 0usize;
        for i in 0..src_len {
            let prev = if i == 0 { src_len - 1 } else { i - 1 };
            let (cur, prev) = (src[i], src[prev]);
            match (
                inside(coord(cur, axis), bound, above),
                inside(coord(prev, axis), bound, above),
            ) {
                (true, true) => emit(&mut dst, &mut dst_len, cur),
                (true, false) => {
                    emit(&mut dst, &mut dst_len, intersect(prev, cur, axis, bound));
                    emit(&mut dst, &mut dst_len, cur);
                }
                (false, true) => emit(&mut dst, &mut dst_len, intersect(prev, cur, axis, bound)),
                (false, false) => {}
            }
        }
        if dst_len > 1 && dst[0].point() == dst[dst_len - 1].point() {
            dst_len -= 1;
        }
        std::mem::swap(&mut src, &mut dst);
        src_len = dst_len;
    }
    let mut n = 0;
    for i in 1..src_len.saturating_sub(1) {
        let tri = [src[0], src[i], src[i + 1]];
        if !degenerate(tri.map(ClipPoint::point)) {
            out[n] = tri;
            n += 1;
        }
    }
    n
}

fn inside(coord: f32, bound: f32, above: bool) -> bool {
    if above {
        coord >= bound
    } else {
        coord <= bound
    }
}

fn coord(p: impl ClipPoint, axis: usize) -> f32 {
    let p = p.point();
    if axis == 0 { p.x } else { p.y }
}

fn emit<P: ClipPoint>(poly: &mut [P; 8], len: &mut usize, p: P) {
    if *len == 0 || poly[*len - 1].point() != p.point() {
        poly[*len] = p;
        *len += 1;
    }
}

/// Intersection of an edge with a clip plane. Endpoints are ordered by their
/// coordinate on the plane axis before interpolating, so traversing a shared
/// edge in either direction gives the identical point, bit for bit. The
/// parameter runs in f64 so coordinates near the f32 limit cannot overflow,
/// and the coordinate on the axis is the bound itself.
fn intersect<P: ClipPoint>(a: P, b: P, axis: usize, bound: f32) -> P {
    let (lo, hi) = if coord(a, axis) <= coord(b, axis) {
        (a, b)
    } else {
        (b, a)
    };
    let t = ((f64::from(bound) - f64::from(coord(lo, axis)))
        / (f64::from(coord(hi, axis)) - f64::from(coord(lo, axis))))
    .clamp(0., 1.);
    let lerp = |x: f32, y: f32| (f64::from(x) + (f64::from(y) - f64::from(x)) * t) as f32;
    let p = if axis == 0 {
        pt(bound, lerp(lo.point().y, hi.point().y))
    } else {
        pt(lerp(lo.point().x, hi.point().x), bound)
    };
    lo.crossing(hi, t, p)
}

fn degenerate([a, b, c]: [Point; 3]) -> bool {
    (f64::from(b.x) - f64::from(a.x)) * (f64::from(c.y) - f64::from(a.y))
        - (f64::from(b.y) - f64::from(a.y)) * (f64::from(c.x) - f64::from(a.x))
        == 0.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Scene, TestRng};

    const RED: Color = [255, 0, 0, 255];
    const CLIP: Rect = Rect::new(10., 10., 20., 20.);

    fn area(vertices: &[Vertex]) -> f64 {
        vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let cross = |a: &Vertex, b: &Vertex, c: &Vertex| {
                    (f64::from(b.position[0]) - f64::from(a.position[0]))
                        * (f64::from(c.position[1]) - f64::from(a.position[1]))
                        - (f64::from(b.position[1]) - f64::from(a.position[1]))
                            * (f64::from(c.position[0]) - f64::from(a.position[0]))
                };
                cross(&t[0], &t[1], &t[2]).abs() / 2.
            })
            .sum()
    }

    /// Count pixel centers covered by the batch triangles, the same point
    /// sampling a rasterizer performs for these flat triangles.
    fn covered_pixels(batch: &Batch, extent: i32) -> usize {
        let inside = |t: &[Vertex], x: f64, y: f64| {
            let sign = |a: &Vertex, b: &Vertex| {
                (f64::from(a.position[0]) - x) * (f64::from(b.position[1]) - y)
                    - (f64::from(a.position[1]) - y) * (f64::from(b.position[0]) - x)
            };
            let [d1, d2, d3] = [sign(&t[0], &t[1]), sign(&t[1], &t[2]), sign(&t[2], &t[0])];
            (d1 >= 0. && d2 >= 0. && d3 >= 0.) || (d1 <= 0. && d2 <= 0. && d3 <= 0.)
        };
        (0..extent)
            .map(|py| {
                (0..extent)
                    .filter(|&px| {
                        let (x, y) = (f64::from(px) + 0.5, f64::from(py) + 0.5);
                        batch
                            .vertices()
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .any(|t| inside(t, x, y))
                    })
                    .count()
            })
            .sum()
    }

    fn within(batch: &Batch, bounds: Bounds) {
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| bounds.contains(pt(v.position[0], v.position[1]))),
            "vertex outside clip: {:?}",
            batch.vertices()
        );
    }

    #[test]
    fn fully_inside_geometry_matches_unclipped_vertices() -> DrawResult {
        let mut plain = Batch::default();
        plain
            .canvas()
            .triangle([pt(12., 12.), pt(28., 14.), pt(14., 28.)], RED)?;
        plain.canvas().quad(
            [pt(12., 12.), pt(28., 12.), pt(28., 28.), pt(12., 28.)],
            RED,
        )?;
        plain.canvas().rect(Rect::new(15., 15., 5., 5.), RED)?;

        let big = Rect::new(-100., -100., 400., 400.);
        let mut clipped = Batch::default();
        let mut canvas = clipped.canvas();
        canvas
            .clipped(big)
            .triangle([pt(12., 12.), pt(28., 14.), pt(14., 28.)], RED)?;
        canvas.clipped(big).quad(
            [pt(12., 12.), pt(28., 12.), pt(28., 28.), pt(12., 28.)],
            RED,
        )?;
        canvas.clipped(big).rect(Rect::new(15., 15., 5., 5.), RED)?;
        assert_eq!(clipped.vertices(), plain.vertices());

        let mut outside = Batch::default();
        let mut canvas = outside.canvas();
        canvas
            .clipped(CLIP)
            .rect(Rect::new(-50., -50., 20., 20.), RED)?;
        canvas
            .clipped(CLIP)
            .triangle([pt(-5., 15.), pt(5., 15.), pt(-5., 25.)], RED)?;
        assert!(outside.vertices().is_empty());
        Ok(())
    }

    #[test]
    fn partial_triangle_covers_only_the_clip_area() -> DrawResult {
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(CLIP)
            .triangle([pt(0., 0.), pt(40., 0.), pt(0., 40.)], RED)?;
        // The 20 by 20 square minus the corner where x + y > 40.
        assert_eq!(area(batch.vertices()), 200.);
        within(&batch, Bounds::from_rect(CLIP).unwrap());

        // An edge lying exactly on the clip boundary is kept whole.
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(CLIP)
            .triangle([pt(10., 5.), pt(10., 35.), pt(25., 20.)], RED)?;
        assert_eq!(area(batch.vertices()), 200.);
        for corner in [[10., 10., 0.], [10., 30., 0.]] {
            assert!(batch.vertices().iter().any(|v| v.position == corner));
        }
        Ok(())
    }

    #[test]
    fn shared_edge_intersection_is_identical_in_both_directions() {
        for ((a, b), axis, bound) in [
            ((pt(-3., 7.), pt(11., 29.)), 0, 5.),
            ((pt(2., -9.), pt(19., 4.)), 1, 1.),
            ((pt(-1e38, 3.), pt(1e38, 9.)), 0, 0.),
        ] {
            let ab = intersect(a, b, axis, bound);
            let ba = intersect(b, a, axis, bound);
            assert_eq!(
                (ab.x.to_bits(), ab.y.to_bits()),
                (ba.x.to_bits(), ba.y.to_bits())
            );
        }
    }

    #[test]
    fn partial_rect_and_quad_fill_the_clip_without_gaps() -> DrawResult {
        let mut rect_batch = Batch::default();
        rect_batch
            .canvas()
            .clipped(CLIP)
            .rect(Rect::new(-10., -10., 80., 80.), RED)?;
        assert_eq!(area(rect_batch.vertices()), 400.);
        assert_eq!(covered_pixels(&rect_batch, 40), 400);

        // Two triangles sharing the quad diagonal. Clipping each one must
        // still cover every pixel center inside the clip rectangle.
        let mut quad_batch = Batch::default();
        quad_batch.canvas().clipped(CLIP).quad(
            [pt(-10., -10.), pt(70., -10.), pt(70., 70.), pt(-10., 70.)],
            RED,
        )?;
        assert_eq!(area(quad_batch.vertices()), 400.);
        assert_eq!(covered_pixels(&quad_batch, 40), 400);
        Ok(())
    }

    #[test]
    fn transformed_geometry_is_clipped_in_pixel_space() -> DrawResult {
        // Panel shapes the knob relative to its track. The knob sticks out
        // past the track on the right and the clip cuts it there. The clip
        // rectangle is in pixel space, not in the translated space.
        let mut scene = Scene::default();
        let mut canvas = scene.canvas();
        let track = Rect::new(100., 100., 112., 64.);
        canvas.rect(track, RED)?;
        canvas
            .clipped(track)
            .translated(100., 100.)
            .rect(Rect::new(80., 8., 48., 48.), [0; 4])?;
        let knob = &scene.overlay.vertices()[6..];
        assert!(knob.iter().all(|v| v.position[0] <= 212.));
        assert_eq!(area(knob), 32. * 48.);

        // A quarter turn swaps the axes. Applied before clipping, a 30 by 10
        // rectangle becomes 10 wide in pixel space and loses 5 columns to
        // the right edge at x = 20, leaving 5 by 30.
        let mut batch = Batch::default();
        let turn = Transform2D {
            x_axis: pt(0., 1.),
            y_axis: pt(-1., 0.),
            translation: Point::default(),
        };
        batch
            .canvas()
            .clipped(Rect::new(0., 0., 20., 100.))
            .translated(25., 10.)
            .transformed(turn)
            .rect(Rect::new(0., 0., 30., 10.), RED)?;
        assert_eq!(area(batch.vertices()), 150.);
        within(
            &batch,
            Bounds::from_rect(Rect::new(0., 0., 20., 100.)).unwrap(),
        );
        Ok(())
    }

    #[test]
    fn nested_clips_intersect_and_disjoint_clips_draw_nothing() -> DrawResult {
        let mut batch = Batch::default();
        let mut canvas = batch.canvas();
        let mut outer = canvas.clipped(Rect::new(0., 0., 100., 100.));
        outer
            .clipped(Rect::new(50., -10., 100., 50.))
            .rect(Rect::new(-10., -10., 200., 200.), RED)?;
        assert_eq!(area(batch.vertices()), 50. * 40.);

        let mut empty = Batch::default();
        let mut canvas = empty.canvas();
        canvas
            .clipped(Rect::new(0., 0., 10., 10.))
            .clipped(Rect::new(20., 20., 10., 10.))
            .rect(Rect::new(-10., -10., 50., 50.), RED)?;
        assert!(empty.vertices().is_empty());
        Ok(())
    }

    #[test]
    fn empty_clips_hide_geometry_and_invalid_points_return_an_error() -> DrawResult {
        for clip_rect in [
            Rect::new(10., 10., 0., 10.),
            Rect::new(10., 10., 10., 0.),
            Rect::new(f32::NAN, 10., 20., 20.),
            Rect::new(10., 10., f32::INFINITY, 20.),
            Rect::new(f32::MAX, 0., f32::MAX, 10.),
        ] {
            let mut batch = Batch::default();
            batch
                .canvas()
                .clipped(clip_rect)
                .rect(Rect::new(-10., -10., 80., 80.), RED)?;
            assert!(batch.vertices().is_empty(), "{clip_rect:?}");
        }

        // A negative size spans its corners, as with Batch::rect.
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(Rect::new(30., 30., -20., -20.))
            .rect(Rect::new(-10., -10., 80., 80.), RED)?;
        assert_eq!(area(batch.vertices()), 400.);

        // Invalid primitives are dropped without touching earlier geometry,
        // and later valid drawing still works.
        let mut batch = Batch::default();
        batch.canvas().rect(Rect::new(12., 12., 4., 4.), RED)?;
        let before = batch.vertices().to_vec();
        let mut canvas = batch.canvas();
        let mut clipped = canvas.clipped(CLIP);
        let invalid = Err(crate::Error::InvalidGeometry);
        assert_eq!(
            clipped.triangle([pt(f32::NAN, 15.), pt(20., 15.), pt(15., 20.)], RED),
            invalid
        );
        assert_eq!(
            clipped.quad(
                [
                    pt(12., 12.),
                    pt(28., 12.),
                    pt(28., f32::INFINITY),
                    pt(12., 28.)
                ],
                RED
            ),
            invalid
        );
        assert_eq!(
            clipped.rect(Rect::new(12., 12., f32::NAN, 4.), RED),
            invalid
        );
        assert_eq!(clipped.rect(Rect::new(12., 12., -2., 4.), RED), invalid);
        clipped.rect(Rect::new(12., 12., 4., 4.), RED)?;
        assert_eq!(&batch.vertices()[..before.len()], before.as_slice());
        assert_eq!(batch.vertices().len(), before.len() + 6);
        Ok(())
    }

    #[test]
    fn invalid_quad_point_drops_the_whole_primitive() -> DrawResult {
        // B belongs only to the first triangle and D only to the second.
        // Either one being invalid must drop the whole quad, even though
        // the other triangle is valid on its own.
        for quad in [
            [pt(10., 10.), pt(f32::NAN, 10.), pt(90., 90.), pt(10., 90.)],
            [pt(10., 10.), pt(90., 10.), pt(90., 90.), pt(10., f32::NAN)],
        ] {
            let mut batch = Batch::default();
            batch.canvas().rect(Rect::new(12., 12., 4., 4.), RED)?;
            let before = batch.vertices().len();
            assert_eq!(
                batch
                    .canvas()
                    .clipped(Rect::new(0., 0., 100., 100.))
                    .quad(quad, RED),
                Err(crate::Error::InvalidGeometry)
            );
            assert_eq!(batch.vertices().len(), before);
        }

        // Same contract through a transform. D sits far out on x, so the
        // scale pushes only D to infinity while A, B and C stay finite.
        let mut batch = Batch::default();
        let scale = Transform2D {
            x_axis: pt(1e38, 0.),
            y_axis: pt(0., 1.),
            translation: Point::default(),
        };
        assert_eq!(
            batch
                .canvas()
                .clipped(Rect::new(-1e38, -10., 3e38, 30.))
                .transformed(scale)
                .quad([pt(0., 0.), pt(1., 0.), pt(1., 1.), pt(100., 0.)], RED),
            Err(crate::Error::InvalidGeometry)
        );
        assert!(batch.vertices().is_empty());
        Ok(())
    }

    #[test]
    fn extreme_coordinates_stay_finite() -> DrawResult {
        let big = 1e38;
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(CLIP)
            .triangle([pt(-big, -big), pt(big, -big), pt(0., big)], RED)?;
        assert!(!batch.vertices().is_empty());
        within(&batch, Bounds::from_rect(CLIP).unwrap());

        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(Rect::new(-big, -big, 2. * big, 2. * big))
            .rect(Rect::new(-1., -1., 2., 2.), RED)?;
        assert_eq!(batch.vertices().len(), 6);
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.position.iter().all(|c| c.is_finite()))
        );
        Ok(())
    }

    #[test]
    fn degenerate_pieces_are_omitted_and_the_parent_borrow_restores() -> DrawResult {
        let mut batch = Batch::default();
        {
            let mut canvas = batch.canvas();
            // A collinear triangle crossing the clip produces degenerate pieces.
            canvas
                .clipped(CLIP)
                .triangle([pt(0., 20.), pt(40., 20.), pt(20., 20.)], RED)?;
        }
        assert!(batch.vertices().is_empty());
        // Dropping the clipped borrow restores the parent coordinates.
        batch.canvas().rect(Rect::new(-10., -10., 80., 80.), RED)?;
        assert_eq!(area(batch.vertices()), 6400.);
        Ok(())
    }

    #[test]
    fn reserved_capacity_needs_no_allocation() -> DrawResult {
        let mut batch = Batch::default();
        batch.reserve_triangles(16)?;
        let ptr = batch.vertices().as_ptr();
        {
            let mut canvas = batch.canvas();
            for _ in 0..4 {
                canvas
                    .clipped(CLIP)
                    .rect(Rect::new(-10., -10., 80., 80.), RED)?;
            }
        }
        assert_eq!(batch.vertices().as_ptr(), ptr);
        Ok(())
    }

    #[test]
    fn random_triangles_stay_finite_inside_the_clip_and_never_grow() -> DrawResult {
        let coords = [
            -1e30, -80., -10., 0., 0.5, 10., 20., 30., 40., 80., 1e30, -0., 1e-30,
        ];
        let clips = [
            Rect::new(10., 10., 20., 20.),
            Rect::new(0., 0., 40., 40.),
            Rect::new(30., 30., -20., -20.),
            Rect::new(10., 10., 0., 20.),
            Rect::new(-5., -5., 15., 15.),
            Rect::new(f32::NAN, 0., 10., 10.),
        ];
        let mut rng = TestRng::new(0xc11b);
        for _ in 0..400 {
            let tri = [
                pt(*rng.pick(&coords), *rng.pick(&coords)),
                pt(*rng.pick(&coords), *rng.pick(&coords)),
                pt(*rng.pick(&coords), *rng.pick(&coords)),
            ];
            let clip_rect = *rng.pick(&clips);
            let mut batch = Batch::default();
            batch.canvas().clipped(clip_rect).triangle(tri, RED)?;
            let new = batch.vertices();
            assert_eq!(new.len() % 3, 0);
            assert!(new.len() <= 15);
            assert!(
                new.iter().all(|v| v.position.iter().all(|n| n.is_finite())),
                "{new:?}"
            );
            match Bounds::from_rect(clip_rect) {
                Some(bounds) => {
                    for v in new {
                        assert!(
                            bounds.contains(pt(v.position[0], v.position[1])),
                            "vertex outside clip: {v:?}"
                        );
                    }
                    let clip_area = f64::from(bounds.right - bounds.left)
                        * f64::from(bounds.bottom - bounds.top);
                    assert!(
                        area(new) <= clip_area + 1e-6,
                        "area {} clip {clip_rect:?}",
                        area(new)
                    );
                }
                None => assert!(new.is_empty()),
            }
            let mut bad = tri;
            bad[rng.below(3)].x = f32::NAN;
            let before = batch.vertices().to_vec();
            assert_eq!(
                batch.canvas().clipped(clip_rect).triangle(bad, RED),
                Err(crate::Error::InvalidGeometry)
            );
            assert_eq!(batch.vertices(), before.as_slice());
        }
        Ok(())
    }

    #[test]
    fn randomized_rects_cover_the_clip_intersection_once() -> DrawResult {
        let transforms: [Transform2D; 6] = [
            Transform2D::IDENTITY,
            Transform2D {
                x_axis: pt(1., 0.),
                y_axis: pt(0., 1.),
                translation: pt(3., -2.),
            },
            Transform2D {
                x_axis: pt(-1., 0.),
                y_axis: pt(0., 1.),
                translation: pt(40., 0.),
            },
            Transform2D {
                x_axis: pt(1., 0.),
                y_axis: pt(0., -2.),
                translation: pt(0., 40.),
            },
            Transform2D {
                x_axis: pt(0., 1.),
                y_axis: pt(-1., 0.),
                translation: pt(40., 0.),
            },
            Transform2D {
                x_axis: pt(2., 0.),
                y_axis: pt(0., 2.),
                translation: pt(-5., -5.),
            },
        ];
        // Translucent on purpose. Area and coverage catch any overlap that
        // would double-blend.
        const FAINT: Color = [200, 40, 90, 128];
        let clip_rect = Rect::new(0., 0., 40., 40.);
        let mut rng = TestRng::new(0xc0ffee);
        let cases = if cfg!(miri) { 2 } else { 400 };
        for _ in 0..cases {
            let rect = Rect::new(
                rng.int_in(-20, 60) as f32,
                rng.int_in(-20, 60) as f32,
                rng.int_in(0, 50) as f32,
                rng.int_in(0, 50) as f32,
            );
            let transform = *rng.pick(&transforms);
            let corners = rect.checked_corners()?;
            let points = corners.map(|p| transform.apply(p));
            let lo_x = points
                .iter()
                .map(|p| p.x)
                .fold(f32::INFINITY, f32::min)
                .max(0.);
            let hi_x = points
                .iter()
                .map(|p| p.x)
                .fold(f32::NEG_INFINITY, f32::max)
                .min(40.);
            let lo_y = points
                .iter()
                .map(|p| p.y)
                .fold(f32::INFINITY, f32::min)
                .max(0.);
            let hi_y = points
                .iter()
                .map(|p| p.y)
                .fold(f32::NEG_INFINITY, f32::max)
                .min(40.);
            let expected = ((hi_x - lo_x).max(0.) * (hi_y - lo_y).max(0.)) as usize;
            for use_quad in [false, true] {
                let mut batch = Batch::default();
                {
                    let mut canvas = batch.canvas();
                    let mut owner = canvas.clipped(clip_rect);
                    let mut clipped = owner.transformed(transform);
                    if use_quad {
                        clipped.quad(corners, FAINT)?;
                    } else {
                        clipped.rect(rect, FAINT)?;
                    }
                }
                assert_eq!(
                    area(batch.vertices()),
                    expected as f64,
                    "{rect:?} {transform:?}"
                );
                assert_eq!(
                    covered_pixels(&batch, 40),
                    expected,
                    "{rect:?} {transform:?} quad={use_quad}"
                );
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "text"))]
#[test]
fn clipped_text_preserves_layout_and_rejects_partial_edits() -> DrawResult {
    use crate::{Batch, BitmapFont, Error, Glyph, Offscreen, Size};
    let glyphs = [Glyph::new('é', 3, &[0b111, 0b101])];
    let font = BitmapFont::new(&glyphs, None)?;
    let mut batch = Batch::default();
    let size = batch
        .canvas()
        .translated(2., 1.)
        .clipped(Rect::new(3., 1., 2., 2.))
        .text(&font, "é", Point::default(), 1., [255; 4])?;
    assert_eq!(
        size,
        Size {
            width: 3.,
            height: 2.
        }
    );
    let mut out = Offscreen::new(6, 4)?;
    out.draw_batch(&batch);
    for y in 0..4 {
        for x in 0..6 {
            let lit = matches!((x, y), (3, 1) | (4, 1) | (4, 2));
            assert_eq!(out.pixel(x, y), Some([if lit { 255 } else { 0 }; 4]));
        }
    }
    batch.retain();
    let before = batch.vertices().to_vec();
    let transform = Transform2D {
        x_axis: pt(1e38, 0.),
        ..Transform2D::IDENTITY
    };
    assert_eq!(
        batch
            .canvas()
            .transformed(transform)
            .text(&font, "éé", Point::default(), 1., [255; 4]),
        Err(Error::InvalidGeometry)
    );
    assert_eq!(batch.vertices(), before);
    assert!(batch.retained());
    Ok(())
}
