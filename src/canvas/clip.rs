use super::{Canvas, Point, Rect, Transform2D};
#[cfg(feature = "paint")]
use crate::Paint;
#[cfg(all(not(feature = "std"), not(test)))]
use crate::float::Float as _;
use crate::{Color, DrawResult, Error, Vertex};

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
/// longer has the six vertices that `Batch::set_width` edits. Externally
/// tessellated triangles with per-vertex color enter through
/// [`Clipped::triangles`].
pub struct Clipped<'a> {
    canvas: Canvas<'a>,
    clip: Option<Bounds>,
    transform: Transform2D,
}

impl<'a> Clipped<'a> {
    #[inline]
    fn new(batch: &'a mut crate::Batch, clip: Option<Bounds>, transform: Transform2D) -> Self {
        Self {
            canvas: Canvas { batch },
            clip,
            transform,
        }
    }
}

impl Canvas<'_> {
    /// Clip drawing to `rect` in pixel space for the lifetime of the borrow.
    pub fn clipped(&mut self, rect: Rect) -> Clipped<'_> {
        Clipped::new(self.batch, Bounds::from_rect(rect), Transform2D::IDENTITY)
    }
}

impl super::Transformed<'_> {
    /// Intersect local drawing with a clip expressed in destination pixels.
    pub fn clipped(&mut self, rect: Rect) -> Clipped<'_> {
        Clipped::new(self.batch, Bounds::from_rect(rect), self.transform)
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
        Clipped::new(self.batch, Some(Bounds::ALL), self.transform)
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

    /// Append triangles tessellated outside the library, clipped to the
    /// current bounds. This is the checked, clipped counterpart of
    /// [`Batch::triangles`](crate::Batch::triangles), which stays raw and
    /// stores values as given. Input order is preserved. A triangle fully
    /// inside is appended with its attributes unchanged, a triangle fully
    /// outside is dropped, and a partial triangle becomes a fan of at most
    /// five triangles with degenerate pieces omitted.
    ///
    /// The view transform applies to X and Y before clipping in pixel
    /// space. Z is not transformed: it is carried through and interpolated
    /// at clip crossings, so a triangle crossing the flat layer Z range
    /// keeps the same depth field and the renderer still cuts it at those
    /// planes. Colors are straight RGBA, matching the shader and CPU
    /// rasterizer, which interpolate the straight channels and premultiply
    /// per pixel. Color and Z stay in f64 through every clip plane and
    /// round only when the final vertex is emitted, so a vertex created
    /// at a crossing stores the exact field value at that crossing
    /// rounded to the nearest byte, however many planes produced it; a
    /// pixel can still differ from an unclipped render masked to the same
    /// rectangle by about one byte step per overlapping clipped layer,
    /// and a pixel center lying exactly on a cut edge follows the stored
    /// f32 crossing, as it does for the uniform-color clip. Uniform
    /// colors stay exact. A crossing on
    /// an edge shared by two triangles is identical bit for bit from
    /// either direction when the shared endpoints match, so translucent
    /// neighbours neither gap nor double-blend along the cut.
    ///
    /// Every vertex is checked: a non-finite Z, or an X or Y that is
    /// non-finite after transformation, anywhere in the slice returns
    /// `Error::InvalidGeometry`. The check runs even when the clip is
    /// empty. Any failure, including allocation failure partway through,
    /// leaves the batch exactly as it was: prefix vertices, marks, tracked
    /// handles and retention are unchanged, although the allocation may
    /// have grown. Only emitted vertices can grow the allocation, so a
    /// mostly invisible slice reserves nothing for the dropped part.
    pub fn triangles(&mut self, triangles: &[[Vertex; 3]]) -> DrawResult {
        let (clip, transform) = (self.clip, self.transform);
        // One rollback for the whole slice: appends only extend the vertex
        // storage, so truncating back to the starting length on failure
        // restores the prefix without touching the key, the tracked
        // boundary, retention or the upload journal.
        self.canvas.batch.try_append(|batch| {
            // Fully-inside triangles accumulate in a bounded stack
            // buffer and flush as one block append, so a long slice
            // pays one capacity check and copy per flush instead of
            // one per triangle. Partial fans flush the buffer first,
            // keeping emission order identical to per-triangle appends.
            let mut pending = [[Vertex::default(); 3]; 32];
            let mut pending_len = 0usize;
            for tri in triangles {
                // The identity view is the common case and needs no
                // arithmetic; it also keeps -0.0 coordinates bit-exact.
                let tri = if transform == Transform2D::IDENTITY {
                    *tri
                } else {
                    tri.map(|v| {
                        let p = transform.apply(pt(v.position[0], v.position[1]));
                        Vertex::new([p.x, p.y, v.position[2]], v.color)
                    })
                };
                if !tri.iter().all(|v| v.position.iter().all(|c| c.is_finite())) {
                    return Err(Error::InvalidGeometry);
                }
                let Some(bounds) = clip else {
                    continue;
                };
                match classify(&tri.map(|v| pt(v.position[0], v.position[1])), bounds) {
                    Class::Inside => {
                        pending[pending_len] = tri;
                        pending_len += 1;
                        if pending_len == pending.len() {
                            batch.triangles(&pending)?;
                            pending_len = 0;
                        }
                    }
                    Class::Outside => {}
                    Class::Partial => {
                        if pending_len != 0 {
                            batch.triangles(&pending[..pending_len])?;
                            pending_len = 0;
                        }
                        // Bounded stack scratch per primitive: a clipped
                        // triangle fans into at most five triangles.
                        let mut out = [[WideVertex::default(); 3]; 5];
                        let len =
                            clip_triangle_partial(tri.map(WideVertex::from), bounds, &mut out);
                        let mut verts = [[Vertex::default(); 3]; 5];
                        for (vert, wide) in verts[..len].iter_mut().zip(&out) {
                            *vert = wide.map(WideVertex::vertex);
                        }
                        batch.triangles(&verts[..len])?;
                    }
                }
            }
            if pending_len != 0 {
                batch.triangles(&pending[..pending_len])?;
            }
            Ok(())
        })
    }

    /// Paint one triangle in local coordinates under this clip. The
    /// paint is sampled at the local points, so it moves with the
    /// shape, and clip crossings interpolate the sampled colors
    /// exactly like [`Clipped::triangles`] vertex colors. A
    /// non-finite local or transformed point returns
    /// `InvalidGeometry` and appends nothing; a non-finite local
    /// point is never sampled.
    #[cfg(feature = "paint")]
    pub fn triangle_paint<P: Paint + ?Sized>(
        &mut self,
        points: [Point; 3],
        paint: &P,
    ) -> DrawResult {
        super::check_points(&points)?;
        let tri = points.map(|p| Vertex::new([p.x, p.y, 0.], paint.sample(p)));
        self.triangles(&[tri])
    }

    /// Paint one quad in local coordinates under this clip.
    /// Sampling and validation match [`Clipped::triangle_paint`];
    /// the quad clips as its two triangles.
    #[cfg(feature = "paint")]
    pub fn quad_paint<P: Paint + ?Sized>(&mut self, points: [Point; 4], paint: &P) -> DrawResult {
        super::check_points(&points)?;
        let [a, b, c, d] = points.map(|p| Vertex::new([p.x, p.y, 0.], paint.sample(p)));
        self.triangles(&[[a, b, c], [a, c, d]])
    }

    /// Paint a rectangle in local coordinates under this clip,
    /// sampling `paint` at its local corners. Size rules match
    /// [`Clipped::rect`].
    #[cfg(feature = "paint")]
    pub fn rect_paint<P: Paint + ?Sized>(&mut self, r: Rect, paint: &P) -> DrawResult {
        self.quad_paint(r.checked_corners()?, paint)
    }

    /// Paint a subdivided rectangle in local coordinates under this
    /// clip, sampling `paint` at every local grid point. Grid rules
    /// match `Canvas::rect_paint_grid`; cells clip independently and
    /// any failure appends nothing.
    #[cfg(feature = "paint")]
    pub fn rect_paint_grid<P: Paint + ?Sized>(
        &mut self,
        r: Rect,
        paint: &P,
        columns: usize,
        rows: usize,
    ) -> DrawResult {
        super::check_rect(r)?;
        if columns == 0 || rows == 0 {
            return Err(Error::InvalidGeometry);
        }
        // The cell count bounds the work even when the clip drops
        // every cell, so overflow fails before sampling.
        columns
            .checked_mul(rows)
            .and_then(|cells| cells.checked_mul(2))
            .ok_or(Error::CapacityOverflow)?;
        let grid_point = |column: usize, row: usize| Point {
            x: (f64::from(r.origin.x) + f64::from(r.size.width) * column as f64 / columns as f64)
                as f32,
            y: (f64::from(r.origin.y) + f64::from(r.size.height) * row as f64 / rows as f64) as f32,
        };
        let start = self.canvas.batch.vertices.len();
        let result = (|| {
            for row in 0..rows {
                for column in 0..columns {
                    self.quad_paint(
                        [
                            grid_point(column, row),
                            grid_point(column + 1, row),
                            grid_point(column + 1, row + 1),
                            grid_point(column, row + 1),
                        ],
                        paint,
                    )?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.canvas.batch.vertices.truncate(start);
        }
        result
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
        Clipped::new(self.canvas.batch, clip, transform)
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
        self.transformed(Transform2D::translation(pt(x, y)))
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
    #[inline]
    fn point(self) -> Point {
        self
    }
    #[inline]
    fn crossing(self, _: Self, _: f64, point: Point) -> Self {
        point
    }
}

/// A vertex carried through the clip planes with Z and the straight color
/// still wide. The point stays f32, exactly as the uniform-color clip
/// stores it, so geometry, coverage and the shared-edge crossing are bit
/// identical to that path. Only the attributes a final vertex would
/// quantize stay in f64: rounding the color to RGBA8 at each plane would
/// let the next plane interpolate already rounded bytes, and the error
/// would grow with every plane a vertex is cut by. Interpolating
/// premultiplied channels and unpremultiplying for storage would instead
/// blow up the error at low alpha, so the wide color is straight, in the
/// same space the shader and CPU rasterizer interpolate.
#[derive(Clone, Copy, Default)]
struct WideVertex {
    point: Point,
    z: f64,
    color: [f64; 4],
}

impl From<Vertex> for WideVertex {
    fn from(vertex: Vertex) -> Self {
        Self {
            point: pt(vertex.position[0], vertex.position[1]),
            z: f64::from(vertex.position[2]),
            color: vertex.color.map(f64::from),
        }
    }
}

impl WideVertex {
    /// Quantize once, at emission. An original vertex round-trips exactly:
    /// f32 and byte values are exact in f64.
    fn vertex(self) -> Vertex {
        Vertex::new(
            [self.point.x, self.point.y, self.z as f32],
            self.color.map(|channel| channel.round() as u8),
        )
    }
}

impl ClipPoint for WideVertex {
    #[inline]
    fn point(self) -> Point {
        self.point
    }

    fn crossing(self, other: Self, t: f64, point: Point) -> Self {
        Self {
            point,
            z: self.z + (other.z - self.z) * t,
            color: core::array::from_fn(|i| self.color[i] + (other.color[i] - self.color[i]) * t),
        }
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
        core::mem::swap(&mut src, &mut dst);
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

    fn vtx(x: f32, y: f32, z: f32, color: Color) -> Vertex {
        Vertex::new([x, y, z], color)
    }

    /// Render `clipped` and the same input unclipped, mask the unclipped
    /// render to the pixel centers inside `clip`, and return the largest
    /// byte difference plus the count of coverage flips at ambiguous
    /// centers. A center within about one f32 ulp of a raw edge or of
    /// the clip boundary can flip coverage because the stored f32
    /// crossing shifts the edge by that much; the uniform-color clip has
    /// the same behavior. A center on a Z plane contour, or exactly on
    /// a fan diagonal of a piece whose Z crosses a layer plane, can also
    /// flip or drop in the CPU rasterizer, which already happens for the
    /// same fan submitted raw. Auditing the random suite below showed
    /// every flip is one of those exact-boundary centers, so the radii
    /// here are the ulp scale itself, not a blanket tolerance. Every
    /// other pixel must match within the byte bound the caller asserts,
    /// and pixels outside the mask must stay at the clear color in the
    /// clipped render, exactly.
    fn masked_oracle_diff(
        clipped: &Batch,
        raw: &[[Vertex; 3]],
        clip: Rect,
        extent: u32,
    ) -> DrawResult<(u8, usize)> {
        const CLEAR: Color = [12, 14, 20, 255];
        let mut got = crate::Offscreen::new(extent, extent)?;
        got.clear(CLEAR);
        got.draw_batch(clipped);
        let mut raw_batch = Batch::default();
        raw_batch.triangles(raw)?;
        let mut want = crate::Offscreen::new(extent, extent)?;
        want.clear(CLEAR);
        want.draw_batch(&raw_batch);
        let bounds = Bounds::from_rect(clip).unwrap();
        let ambiguous = |cx: f64, cy: f64| {
            // One f32 ulp at these coordinates is under 4e-6 pixels; a Z
            // contour shifts by the f32 rounding of the crossing Z.
            let near = |v: f64| v.abs() < 4e-6;
            if near(cx - f64::from(bounds.left))
                || near(cx - f64::from(bounds.right))
                || near(cy - f64::from(bounds.top))
                || near(cy - f64::from(bounds.bottom))
            {
                return true;
            }
            raw.iter().any(|tri| {
                let p: [[f64; 3]; 3] = tri.map(|v| v.position.map(f64::from));
                let edge = |a: [f64; 3], b: [f64; 3]| {
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 == 0. {
                        0.
                    } else {
                        (((cx - a[0]) * dx + (cy - a[1]) * dy) / len2).clamp(0., 1.)
                    };
                    let (ex, ey) = (a[0] + dx * t - cx, a[1] + dy * t - cy);
                    ex * ex + ey * ey < 1.6e-11
                };
                if edge(p[0], p[1]) || edge(p[1], p[2]) || edge(p[2], p[0]) {
                    return true;
                }
                // Z at the center, when inside, near a layer plane.
                let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1])
                    - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0]);
                if area == 0. {
                    return false;
                }
                let w = [
                    ((p[1][0] - cx) * (p[2][1] - cy) - (p[1][1] - cy) * (p[2][0] - cx)) / area,
                    ((p[2][0] - cx) * (p[0][1] - cy) - (p[2][1] - cy) * (p[0][0] - cx)) / area,
                    ((p[0][0] - cx) * (p[1][1] - cy) - (p[0][1] - cy) * (p[1][0] - cx)) / area,
                ];
                if w.iter().any(|w| *w < 0.) {
                    return false;
                }
                let z: f64 = w.iter().zip(p).map(|(w, v)| w * v[2]).sum();
                near(z - 1.) || near(z + 1.)
            }) || clipped.vertices().as_chunks::<3>().0.iter().any(|tri| {
                let crosses = tri.iter().any(|v| v.position[2] < -1.)
                    || tri.iter().any(|v| v.position[2] > 1.);
                crosses
                    && [(0, 1), (1, 2), (2, 0)].iter().any(|&(i, j)| {
                        let (a, b) = (tri[i].position, tri[j].position);
                        let (dx, dy) = (f64::from(b[0] - a[0]), f64::from(b[1] - a[1]));
                        let len2 = dx * dx + dy * dy;
                        if len2 == 0. {
                            return false;
                        }
                        let t = (((cx - f64::from(a[0])) * dx + (cy - f64::from(a[1])) * dy)
                            / len2)
                            .clamp(0., 1.);
                        let (ex, ey) =
                            (f64::from(a[0]) + dx * t - cx, f64::from(a[1]) + dy * t - cy);
                        ex * ex + ey * ey < 1.6e-11
                    })
            })
        };
        let (mut max_diff, mut flips) = (0u8, 0usize);
        for y in 0..extent {
            for x in 0..extent {
                let center = pt(x as f32 + 0.5, y as f32 + 0.5);
                let expected = if bounds.contains(center) {
                    want.pixel(x, y).unwrap()
                } else {
                    assert_eq!(got.pixel(x, y), Some(CLEAR), "painted outside clip");
                    CLEAR
                };
                let diff = got
                    .pixel(x, y)
                    .unwrap()
                    .iter()
                    .zip(expected)
                    .map(|(g, w)| g.abs_diff(w))
                    .max()
                    .unwrap();
                if diff > 1 && ambiguous(f64::from(center.x), f64::from(center.y)) {
                    flips += 1;
                } else {
                    max_diff = max_diff.max(diff);
                }
            }
        }
        Ok((max_diff, flips))
    }

    #[test]
    fn external_triangles_inside_verbatim_outside_dropped_empty_ok() -> DrawResult {
        let inside = [
            vtx(12., 12., -0.5, [255, 0, 0, 128]),
            vtx(28., 14., 0.25, [0, 255, 0, 200]),
            vtx(14., 28., 0.75, [0, 0, 255, 255]),
        ];
        let outside = [
            vtx(-40., 12., 0., RED),
            vtx(-20., 12., 0., RED),
            vtx(-40., 28., 0., RED),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[])?;
        batch
            .canvas()
            .clipped(CLIP)
            .triangles(&[outside, inside, outside])?;
        assert_eq!(batch.vertices(), inside.as_slice());

        // An empty clip drops valid input but still validates it, matching
        // the uniform-color calls.
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(Rect::new(10., 10., 0., 20.))
            .triangles(&[inside])?;
        assert!(batch.vertices().is_empty());
        let mut bad = inside;
        bad[1].position[2] = f32::NAN;
        assert_eq!(
            batch
                .canvas()
                .clipped(Rect::new(10., 10., 0., 20.))
                .triangles(&[bad]),
            Err(Error::InvalidGeometry)
        );
        Ok(())
    }

    #[test]
    fn external_crossings_interpolate_straight_color_and_z() -> DrawResult {
        // A is transparent red, B opaque blue, C opaque green. The left
        // plane cuts A-B and A-C at their midpoints. Straight-space
        // interpolation gives [128, 0, 128, 128] on A-B; premultiplied
        // interpolation repacked to straight would give [0, 0, 255, 128]
        // and visibly shift the gradient. Z runs past both flat layer
        // planes (-1 and 1) and must keep its field through the cut.
        let tri = [
            vtx(0., 20., -2., [255, 0, 0, 0]),
            vtx(20., 20., 2., [0, 0, 255, 255]),
            vtx(20., 30., 0.5, [0, 255, 0, 255]),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[tri])?;
        within(&batch, Bounds::from_rect(CLIP).unwrap());
        for expected in [
            vtx(10., 20., 0., [128, 0, 128, 128]),
            vtx(10., 25., -0.75, [128, 128, 0, 128]),
            tri[1],
            tri[2],
        ] {
            assert!(
                batch.vertices().contains(&expected),
                "missing {expected:?} in {:?}",
                batch.vertices()
            );
        }
        let (diff, flips) = masked_oracle_diff(&batch, &[tri], CLIP, 40)?;
        assert!(diff <= 1 && flips == 0, "diff {diff} flips {flips}");
        Ok(())
    }

    #[test]
    fn external_shared_edge_crossing_is_identical_in_both_directions() {
        let a = WideVertex::from(vtx(-3., 7., -1.5, [255, 10, 0, 0]));
        let b = WideVertex::from(vtx(11., 29., 1.5, [0, 20, 255, 255]));
        for (axis, bound) in [(0, 5.), (1, 20.)] {
            let ab = intersect(a, b, axis, bound);
            let ba = intersect(b, a, axis, bound);
            // Wide attributes match bit for bit, so the emitted vertices
            // match too, whichever neighbour computes the crossing.
            assert_eq!(
                (ab.point.x.to_bits(), ab.point.y.to_bits(), ab.z.to_bits()),
                (ba.point.x.to_bits(), ba.point.y.to_bits(), ba.z.to_bits())
            );
            assert_eq!(ab.color.map(f64::to_bits), ba.color.map(f64::to_bits));
            assert_eq!(ab.vertex(), ba.vertex());
        }
    }

    #[test]
    fn external_multi_plane_corners_store_the_exact_field_rounded_once() -> DrawResult {
        // The triangle covers the whole clip, so every emitted vertex is
        // a clip corner cut by two or more planes in sequence. The exact
        // straight field at the corners is [105, 40.75, 119.25, 124.25],
        // [108.05, 58.70, 177.30, 49.54], [76.81, 55.94, 188.06, 32.11]
        // and [73.76, 37.99, 130.01, 106.82]. Quantizing the color at
        // each plane instead stored 40, 49, 187 and 129 in the channels
        // that round up here: one byte off the correctly rounded field,
        // accumulated over the planes.
        let tri = [
            vtx(-25., -5., 0., [165, 77, 202, 24]),
            vtx(55., 15., 0., [37, 48, 187, 29]),
            vtx(5., 55., 0., [109, 19, 44, 222]),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[tri])?;
        assert_eq!(area(batch.vertices()), 400.);
        for expected in [
            vtx(10., 30., 0., [105, 41, 119, 124]),
            vtx(10., 10., 0., [108, 59, 177, 50]),
            vtx(30., 10., 0., [77, 56, 188, 32]),
            vtx(30., 30., 0., [74, 38, 130, 107]),
        ] {
            assert!(
                batch.vertices().contains(&expected),
                "missing {expected:?} in {:?}",
                batch.vertices()
            );
        }
        let (diff, flips) = masked_oracle_diff(&batch, &[tri], CLIP, 40)?;
        assert!(diff <= 1 && flips == 0, "diff {diff} flips {flips}");
        Ok(())
    }

    #[test]
    fn external_covering_triangles_round_the_field_once_at_any_rotation() -> DrawResult {
        // Equilateral triangles of radius 40 around the clip center cover
        // the clip at any rotation, so all four planes cut and every
        // emitted vertex is a corner produced by several planes. The
        // channel gradient is at most 255 over the 60 pixel altitude, so
        // the f32 crossing position moves the field by far less than the
        // slack: a stored channel more than half a byte from the exact
        // field at its position can only be rounding accumulated over
        // planes, which quantizing per plane produced in about half of
        // random cases like these.
        let mut rng = TestRng::new(0xbeef);
        for _ in 0..200 {
            let base = rng.below(360) as f64;
            let tri: [Vertex; 3] = core::array::from_fn(|i| {
                let angle = (base + 120. * i as f64).to_radians();
                vtx(
                    (20. + 40. * angle.cos()) as f32,
                    (20. + 40. * angle.sin()) as f32,
                    0.,
                    core::array::from_fn(|_| rng.below(256) as u8),
                )
            });
            let mut batch = Batch::default();
            batch.canvas().clipped(CLIP).triangles(&[tri])?;
            assert_eq!(batch.vertices().len(), 6);
            let [a, b, c] = tri.map(|v| v.position.map(f64::from));
            let area2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            for vertex in batch.vertices() {
                let (x, y) = (f64::from(vertex.position[0]), f64::from(vertex.position[1]));
                let w = [
                    ((b[0] - x) * (c[1] - y) - (b[1] - y) * (c[0] - x)) / area2,
                    ((c[0] - x) * (a[1] - y) - (c[1] - y) * (a[0] - x)) / area2,
                    ((a[0] - x) * (b[1] - y) - (a[1] - y) * (b[0] - x)) / area2,
                ];
                for channel in 0..4 {
                    let exact: f64 = w
                        .iter()
                        .zip(&tri)
                        .map(|(w, v)| w * f64::from(v.color[channel]))
                        .sum();
                    let error = (f64::from(vertex.color[channel]) - exact).abs();
                    assert!(
                        error <= 0.51,
                        "channel {channel} error {error} at ({x}, {y}) for {tri:?}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn external_thin_and_tessellated_pieces_match_the_masked_oracle() -> DrawResult {
        // A thin sliver crossing the bottom corners, steep in alpha.
        let sliver = [
            vtx(0., 28.9, 0., [255, 0, 0, 30]),
            vtx(40., 29.1, 0., [0, 255, 0, 220]),
            vtx(20., 31.05, 0., [0, 0, 255, 255]),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[sliver])?;
        let (diff, flips) = masked_oracle_diff(&batch, &[sliver], CLIP, 40)?;
        assert!(diff <= 1 && flips == 0, "sliver diff {diff} flips {flips}");

        // A tessellated arc fan whose shared edges cross the clip corner:
        // neighbours must agree on every shared crossing, or the
        // translucent fan gaps or double-blends along the cut.
        let center = vtx(5., 5., 0., [255, 255, 255, 90]);
        let arc: Vec<Vertex> = (0..13)
            .map(|k| {
                let angle = (-20. + 10. * k as f64).to_radians();
                vtx(
                    (5. + 38. * angle.cos()) as f32,
                    (5. + 38. * angle.sin()) as f32,
                    0.,
                    [
                        (255 * k / 12) as u8,
                        (255 * (12 - k) / 12) as u8,
                        128,
                        60 + 15 * k as u8,
                    ],
                )
            })
            .collect();
        let fan: Vec<[Vertex; 3]> = (0..12).map(|k| [center, arc[k], arc[k + 1]]).collect();
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&fan)?;
        let (diff, flips) = masked_oracle_diff(&batch, &fan, CLIP, 40)?;
        assert!(diff <= 1 && flips == 0, "fan diff {diff} flips {flips}");
        Ok(())
    }

    #[test]
    fn external_translucent_quad_has_no_seam_in_either_diagonal_order() -> DrawResult {
        // Gradient quad larger than the clip, translucent, cut on all four
        // sides. Either diagonal, clipped piece by piece, must match the
        // masked unclipped render within one byte step: a gap or a double
        // blend along the shared diagonal or the cut would exceed that.
        let corners = [
            vtx(-10., -10., 0., [255, 0, 0, 160]),
            vtx(50., -10., 0., [0, 255, 0, 160]),
            vtx(50., 50., 0., [0, 0, 255, 160]),
            vtx(-10., 50., 0., [255, 255, 0, 160]),
        ];
        let [a, b, c, d] = corners;
        for tris in [[[a, b, c], [a, c, d]], [[a, b, d], [b, c, d]]] {
            let mut batch = Batch::default();
            batch.canvas().clipped(CLIP).triangles(&tris)?;
            assert_eq!(area(batch.vertices()), 400.);
            assert_eq!(covered_pixels(&batch, 40), 400);
            let (diff, flips) = masked_oracle_diff(&batch, &tris, CLIP, 40)?;
            assert!(diff <= 1 && flips == 0, "diff {diff} flips {flips}");
        }
        Ok(())
    }

    #[test]
    fn external_late_failure_leaves_prefix_handles_and_retention() -> DrawResult {
        let mut batch = Batch::default();
        let handle = batch
            .canvas()
            .track_rect(Rect::new(12., 12., 4., 4.), RED)?;
        let mark = batch.mark()?;
        batch.retain();
        let before = batch.vertices().to_vec();
        let (key, tracked) = (batch.key, batch.tracked);
        assert!(batch.retained());

        let inside = [
            vtx(12., 12., 0., [255, 0, 0, 128]),
            vtx(28., 12., 0., [0, 255, 0, 128]),
            vtx(12., 28., 0., [0, 0, 255, 128]),
        ];
        let partial = [
            vtx(0., 20., 0., RED),
            vtx(40., 20., 0., RED),
            vtx(20., 40., 0., RED),
        ];
        // Valid pieces first, failure in the last triangle: nothing from
        // this call may survive, and nothing before it may change.
        for bad in [
            vtx(f32::NAN, 20., 0., RED),
            vtx(20., f32::INFINITY, 0., RED),
            vtx(20., 20., f32::NAN, RED),
            vtx(20., 20., f32::NEG_INFINITY, RED),
        ] {
            assert_eq!(
                batch.canvas().clipped(CLIP).triangles(&[
                    inside,
                    partial,
                    [bad, inside[1], inside[2]]
                ]),
                Err(Error::InvalidGeometry)
            );
            assert_eq!(batch.vertices(), before.as_slice());
            assert_eq!((batch.key, batch.tracked), (key, tracked));
            assert!(batch.retained());
        }
        // The handle and mark from before the failures still work, and a
        // later valid call appends normally.
        batch.set_color(handle, [9, 9, 9, 255])?;
        batch.rewind(mark)?;
        batch.canvas().clipped(CLIP).triangles(&[inside])?;
        assert_eq!(batch.vertices().len(), before.len() + 3);

        // A transform that overflows only the last triangle fails the
        // same way.
        let mut batch = Batch::default();
        batch.canvas().rect(Rect::new(12., 12., 4., 4.), RED)?;
        let before = batch.vertices().to_vec();
        let scale = Transform2D {
            x_axis: pt(1e38, 0.),
            ..Transform2D::IDENTITY
        };
        let small = [
            vtx(0., 0., 0., RED),
            vtx(1., 0., 0., RED),
            vtx(0., 1., 0., RED),
        ];
        let far = [
            vtx(100., 0., 0., RED),
            vtx(101., 0., 0., RED),
            vtx(100., 1., 0., RED),
        ];
        assert_eq!(
            batch
                .canvas()
                .clipped(Rect::new(-1e38, -10., 3e38, 30.))
                .transformed(scale)
                .triangles(&[small, far]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(batch.vertices(), before.as_slice());
        Ok(())
    }

    #[test]
    fn external_capacity_tracks_emitted_vertices_only() -> DrawResult {
        let outside = [
            vtx(-40., 0., 0., RED),
            vtx(-20., 0., 0., RED),
            vtx(-40., 20., 0., RED),
        ];
        let inside = [
            vtx(12., 12., 0., RED),
            vtx(28., 12., 0., RED),
            vtx(12., 28., 0., RED),
        ];
        // A wholly invisible slice grows nothing.
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[outside; 1000])?;
        assert!(batch.vertices().is_empty());
        assert_eq!(batch.vertices.capacity(), 0);
        // One visible triangle among a thousand outside ones reserves for
        // the emitted vertices, not for the input.
        let mut input = vec![outside; 999];
        input.push(inside);
        batch.canvas().clipped(CLIP).triangles(&input)?;
        assert_eq!(batch.vertices().len(), 3);
        assert!(
            batch.vertices.capacity() <= 12,
            "{}",
            batch.vertices.capacity()
        );
        // A late failure after growth keeps the capacity but no vertices.
        let mut batch = Batch::default();
        let mut input = vec![inside; 100];
        input.push([vtx(f32::NAN, 0., 0., RED), inside[1], inside[2]]);
        assert_eq!(
            batch.canvas().clipped(CLIP).triangles(&input),
            Err(Error::InvalidGeometry)
        );
        assert!(batch.vertices().is_empty());
        assert!(batch.vertices.capacity() > 0);
        Ok(())
    }

    #[test]
    fn external_transform_applies_to_xy_before_clipping_z_carried() -> DrawResult {
        let tri = [
            vtx(0., 0., -0.25, [255, 0, 0, 255]),
            vtx(30., 0., 0.5, [0, 255, 0, 255]),
            vtx(0., 30., 1.5, [0, 0, 255, 128]),
        ];
        // Nested: translate, then quarter-turn inside the clip. Compare
        // against the same composed transform applied by hand and clipped
        // with no view transform.
        let turn = Transform2D {
            x_axis: pt(0., 1.),
            y_axis: pt(-1., 0.),
            translation: pt(0., 0.),
        };
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(CLIP)
            .translated(40., 10.)
            .transformed(turn)
            .triangles(&[tri])?;
        let composed = Transform2D {
            translation: pt(40., 10.),
            ..Transform2D::IDENTITY
        }
        .compose(turn);
        let moved = tri.map(|v| {
            let p = composed.apply(pt(v.position[0], v.position[1]));
            vtx(p.x, p.y, v.position[2], v.color)
        });
        let mut expected = Batch::default();
        expected.canvas().clipped(CLIP).triangles(&[moved])?;
        assert_eq!(batch.vertices(), expected.vertices());
        assert!(!batch.vertices().is_empty());
        within(&batch, Bounds::from_rect(CLIP).unwrap());
        Ok(())
    }

    #[test]
    fn external_uniform_matches_uniform_triangle_and_degenerates() -> DrawResult {
        // Uniform color at z 0 must reproduce Clipped::triangle exactly,
        // so the existing path and the external path cannot drift apart.
        for points in [
            [pt(0., 0.), pt(40., 0.), pt(0., 40.)],
            [pt(12., 12.), pt(28., 14.), pt(14., 28.)],
            [pt(-10., 20.), pt(50., 20.), pt(20., 50.)],
            [pt(10., 5.), pt(10., 35.), pt(25., 20.)],
        ] {
            let mut uniform = Batch::default();
            uniform.canvas().clipped(CLIP).triangle(points, RED)?;
            let mut external = Batch::default();
            external
                .canvas()
                .clipped(CLIP)
                .triangles(&[points.map(|p| vtx(p.x, p.y, 0., RED))])?;
            assert_eq!(external.vertices(), uniform.vertices(), "{points:?}");
        }
        // A degenerate triangle fully inside is kept verbatim, like the
        // uniform path; a degenerate partial produces no pieces.
        let flat = [
            vtx(12., 20., 0., RED),
            vtx(20., 20., 0., RED),
            vtx(28., 20., 0., RED),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[flat])?;
        assert_eq!(batch.vertices(), flat.as_slice());
        let crossing = [
            vtx(0., 20., 0., RED),
            vtx(40., 20., 0., RED),
            vtx(20., 20., 0., RED),
        ];
        let duplicate = [
            vtx(0., 20., 0., [255, 0, 0, 255]),
            vtx(0., 20., 0., [0, 255, 0, 255]),
            vtx(40., 20., 0., [0, 0, 255, 255]),
        ];
        let mut batch = Batch::default();
        batch
            .canvas()
            .clipped(CLIP)
            .triangles(&[crossing, duplicate])?;
        assert!(batch.vertices().is_empty());
        Ok(())
    }

    #[test]
    fn external_extremes_stay_finite_and_fractional_bounds_match_oracle() -> DrawResult {
        let big = 1e38;
        let tri = [
            vtx(-big, -big, -big, [255, 0, 0, 0]),
            vtx(big, -big, big, [0, 255, 0, 128]),
            vtx(0., big, 0., [0, 0, 255, 255]),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(CLIP).triangles(&[tri])?;
        assert!(!batch.vertices().is_empty());
        assert!(
            batch
                .vertices()
                .iter()
                .all(|v| v.position.iter().all(|c| c.is_finite()))
        );
        within(&batch, Bounds::from_rect(CLIP).unwrap());

        // Fractional clip bounds: coverage follows pixel centers, and the
        // gradient matches the masked oracle within one byte step.
        let clip = Rect::new(10.3, 9.7, 20.4, 18.9);
        let tri = [
            vtx(-5., -5., 0., [255, 0, 0, 200]),
            vtx(45., 5., 0., [0, 255, 0, 200]),
            vtx(5., 45., 0., [0, 0, 255, 200]),
        ];
        let mut batch = Batch::default();
        batch.canvas().clipped(clip).triangles(&[tri])?;
        within(&batch, Bounds::from_rect(clip).unwrap());
        let (diff, flips) = masked_oracle_diff(&batch, &[tri], clip, 40)?;
        assert!(diff <= 1 && flips == 0, "diff {diff} flips {flips}");
        Ok(())
    }

    #[test]
    fn external_reserved_capacity_needs_no_allocation() -> DrawResult {
        let mut batch = Batch::default();
        batch.reserve_triangles(64)?;
        let ptr = batch.vertices().as_ptr();
        let partial = [
            vtx(0., 0., 0., [255, 0, 0, 128]),
            vtx(40., 0., 0., [0, 255, 0, 128]),
            vtx(0., 40., 0., [0, 0, 255, 128]),
        ];
        for _ in 0..8 {
            batch.canvas().clipped(CLIP).triangles(&[partial; 4])?;
        }
        assert_eq!(batch.vertices().as_ptr(), ptr);
        Ok(())
    }

    #[test]
    fn external_random_triangles_match_masked_oracle() -> DrawResult {
        let coords = [-30., -5., 0., 9.5, 10., 15.25, 20., 29.75, 30., 45.];
        let depths = [-2., -0.5, 0., 0.7, 2.];
        let mut rng = TestRng::new(0xe11e);
        for _ in 0..300 {
            let tri = core::array::from_fn(|_| {
                vtx(
                    *rng.pick(&coords),
                    *rng.pick(&coords),
                    *rng.pick(&depths),
                    core::array::from_fn(|_| rng.below(256) as u8),
                )
            });
            let mut batch = Batch::default();
            batch.canvas().clipped(CLIP).triangles(&[tri])?;
            assert_eq!(batch.vertices().len() % 3, 0);
            assert!(batch.vertices().len() <= 15);
            assert!(
                batch
                    .vertices()
                    .iter()
                    .all(|v| v.position.iter().all(|c| c.is_finite()))
            );
            within(&batch, Bounds::from_rect(CLIP).unwrap());
            let (diff, flips) = masked_oracle_diff(&batch, &[tri], CLIP, 40)?;
            // Flips are pixel centers lying exactly on a raw edge, a Z
            // contour or a fan diagonal (see masked_oracle_diff): the
            // worst case is the centers along one raw edge crossing the
            // clip, seven for this coordinate set, 28 across all cases.
            assert!(
                diff <= 1 && flips <= 7,
                "diff {diff} flips {flips} {tri:?} -> {:?}",
                batch.vertices()
            );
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
