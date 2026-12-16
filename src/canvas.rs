use crate::{Batch, Color, DrawResult, Error, Vertex};
use std::{
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};

mod clip;
pub use clip::Clipped;
#[cfg(feature = "textures")]
pub use clip::TextureCanvas;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
/// A 2D point in drawing coordinates.
pub struct Point {
    /// X coordinate.
    pub x: f32,
    /// Y coordinate.
    pub y: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
/// Width and height in drawing coordinates.
pub struct Size {
    /// Extent along X in the drawing space of the target layer. Drawing
    /// checks reject negative values. Zero stays valid for bars and lines.
    pub width: f32,
    /// Extent along Y. Same rules as `width`.
    pub height: f32,
}

/// An axis-aligned rectangle in pixel coordinates for canvas drawing.
/// `Rect::new` only stores the values. The drawing calls check them and
/// return `InvalidGeometry` without appending on bad input.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Origin corner of the rectangle.
    pub origin: Point,
    /// Extent from the origin. Canvas drawing rejects negative values.
    pub size: Size,
}

pub(crate) fn check_rect(r: Rect) -> DrawResult {
    let right = r.origin.x + r.size.width;
    let bottom = r.origin.y + r.size.height;
    if r.size.width >= 0. && r.size.height >= 0. && right.is_finite() && bottom.is_finite() {
        Ok(())
    } else {
        Err(Error::InvalidGeometry)
    }
}

fn check_points(points: &[Point]) -> DrawResult {
    if points.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        Ok(())
    } else {
        Err(Error::InvalidGeometry)
    }
}

impl Rect {
    pub(crate) fn checked_corners(self) -> DrawResult<[Point; 4]> {
        check_rect(self)?;
        let Point { x, y } = self.origin;
        let right = x + self.size.width;
        let bottom = y + self.size.height;
        Ok([
            Point { x, y },
            Point { x: right, y },
            Point {
                x: right,
                y: bottom,
            },
            Point { x, y: bottom },
        ])
    }

    /// Store the origin and size as given. Nothing is checked here. Drawing
    /// calls check the values and return `InvalidGeometry` on bad input.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    /// True when `point` lies in the half-open rectangle
    /// `[origin, origin + size)` on both axes. The origin edges are
    /// inside and the far edges are outside, so a point on an edge
    /// shared by two abutting rectangles belongs to exactly one of
    /// them: the one that starts there.
    ///
    /// Nothing is normalized or checked, matching the drawing rules
    /// that reject negative sizes instead of flipping them. A zero or
    /// negative extent contains nothing. A NaN origin, extent or point
    /// coordinate contains nothing, and no infinite point is inside.
    /// An infinite extent reaches every finite point past the origin
    /// on that axis. When `origin + size` overflows `f32` it becomes
    /// infinite, with that same reach. Clipping is the one place that
    /// normalizes a negative extent, because a clip region has no
    /// direction; hit testing keeps the direction the caller wrote.
    #[inline]
    pub fn contains(self, point: Point) -> bool {
        point.x >= self.origin.x
            && point.x < self.origin.x + self.size.width
            && point.y >= self.origin.y
            && point.y < self.origin.y + self.size.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// Affine 2D transform. A point maps to `x_axis * p.x + y_axis * p.y`,
/// then the translation is added.
pub struct Transform2D {
    /// Image of the local X unit vector before translation.
    pub x_axis: Point,
    /// Image of the local Y unit vector before translation.
    pub y_axis: Point,
    /// Offset added after the axes are applied.
    pub translation: Point,
}

impl Transform2D {
    /// Transform that leaves points unchanged.
    pub const IDENTITY: Self = Self {
        x_axis: Point { x: 1., y: 0. },
        y_axis: Point { x: 0., y: 1. },
        translation: Point { x: 0., y: 0. },
    };

    fn vector(self, p: Point) -> Point {
        Point {
            x: self.x_axis.x * p.x + self.y_axis.x * p.y,
            y: self.x_axis.y * p.x + self.y_axis.y * p.y,
        }
    }

    /// Transform one point through the axes and the translation.
    pub fn apply(self, p: Point) -> Point {
        let d = self.vector(p);
        Point {
            x: d.x + self.translation.x,
            y: d.y + self.translation.y,
        }
    }

    fn compose(self, local: Self) -> Self {
        Self {
            x_axis: self.vector(local.x_axis),
            y_axis: self.vector(local.y_axis),
            translation: self.apply(local.translation),
        }
    }

}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Handle to a rectangle recorded with [`Canvas::track_rect`]. The handle
/// works only on the batch that created it, and only while its vertices stay
/// in place. Clearing or removing tracked geometry invalidates it.
pub struct RectId(Mark);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Saved vertex boundary in a batch. Pass it to [`Batch::rewind`] to discard
/// geometry appended after the mark.
pub struct Mark {
    key: NonZeroUsize,
    end: u32,
}

/// Handles for a run of rectangles tracked by one
/// [`Canvas::track_rects`] call. The run captures the batch key, the
/// first vertex of the run and the rectangle count. [`RectRun::get`]
/// derives the handle for a rectangle inside the run and returns
/// `None` outside it. Non-rectangle geometry appended after the run
/// stays unreachable through the run. Handles from a run of a batch
/// that was rewound or cleared fail with `InvalidHandle` at edit time,
/// like any stale [`RectId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectRun {
    key: NonZeroUsize,
    start: u32,
    count: u32,
}

impl RectRun {
    /// Number of rectangles in the run.
    pub fn len(&self) -> usize {
        self.count as usize
    }

    /// True when the run holds no rectangles.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Handle for the rectangle at `index` in the run, or `None` when
    /// `index` is at or past [`RectRun::len`]. Pure bounds arithmetic
    /// on the captured run. A stale handle fails later in the typed
    /// edit calls, not here.
    pub fn get(&self, index: usize) -> Option<RectId> {
        if index >= self.count as usize {
            return None;
        }
        let end = (self.start as usize)
            .checked_add(index.checked_mul(6)?)?
            .checked_add(6)?;
        Some(RectId(Mark {
            key: self.key,
            end: u32::try_from(end).ok()?,
        }))
    }
}

/// Pixel-space drawing over a batch. Coordinates use pixels with positive
/// Y down when the batch goes to a flat layer. Canvas calls validate
/// points and rectangle sizes here, then delegate to the raw batch
/// appends. The raw batch calls store values as given in every build.
pub struct Canvas<'a> {
    pub(crate) batch: &'a mut Batch,
}

impl Batch {
    /// Borrow this batch for checked pixel-space drawing.
    pub fn canvas(&mut self) -> Canvas<'_> {
        Canvas { batch: self }
    }

    // The key follows a batch when it moves. Reusing a vector address cannot
    // revive an old handle or an image's cached vertices.
    pub(super) fn ensure_key(&mut self) -> DrawResult<NonZeroUsize> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        if let Some(key) = self.key {
            return Ok(key);
        }
        let key = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()
            .and_then(NonZeroUsize::new)
            .ok_or(Error::CapacityOverflow)?;
        self.key = Some(key);
        Ok(key)
    }

    /// Save a boundary between drawing operations.
    pub fn mark(&mut self) -> DrawResult<Mark> {
        let key = self.ensure_key()?;
        self.tracked = self.vertices.len() as u32;
        Ok(Mark {
            key,
            end: self.tracked,
        })
    }

    /// Discard geometry appended after the mark, keeping the allocation.
    pub fn rewind(&mut self, mark: Mark) -> DrawResult {
        if self.key != Some(mark.key) {
            return Err(Error::InvalidHandle);
        }
        self.truncate_triangles(mark.end as usize / 3);
        Ok(())
    }

    // A live RectId comes from track_rect or a RectRun on this batch.
    // RectId fields stay private, so callers cannot forge an end. The
    // key check rejects stale handles. Callers recheck the range with
    // get or get_mut before touching vertices.
    #[inline]
    fn rect_range(&self, rect: RectId) -> DrawResult<std::ops::Range<usize>> {
        let Mark { key, end } = rect.0;
        if self.key != Some(key) {
            return Err(Error::InvalidHandle);
        }
        let end = end as usize;
        let start = end.checked_sub(6).ok_or(Error::InvalidHandle)?;
        Ok(start..end)
    }

    fn mark_upload(&mut self, range: std::ops::Range<usize>) {
        #[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "window"))]
        if self.retained.is_some() {
            self.upload.mark(range);
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows"), feature = "window")))]
        let _ = range;
    }

    /// Update the right edge of an axis-aligned rectangle in batch coordinates.
    /// Width uses the batch coordinate unit and must be finite and
    /// non-negative. Zero keeps the useful degenerate bar from `track_rect`.
    /// A bad width or a stale handle leaves every vertex unchanged.
    #[inline]
    pub fn set_width(&mut self, rect: RectId, width: f32) -> DrawResult {
        let range = self.rect_range(rect)?;
        if width < 0. {
            return Err(Error::InvalidGeometry);
        }
        let fill = self
            .vertices
            .get_mut(range.start..range.end)
            .ok_or(Error::InvalidHandle)?;
        let right = fill[0].position[0] + width;
        // A NaN or infinite width lands here as a non-finite right edge.
        // Validate before marking or writing. A failed update must not
        // mark a Vulkan upload revision for vertices that stay unchanged.
        if !right.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        // B and both copies of C form the right edge in ABC, ACD order.
        #[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "window"))]
        if self.retained.is_some() {
            self.upload.mark(range.start..range.end);
        }
        for i in [1, 2, 4] {
            fill[i].position[0] = right;
        }
        Ok(())
    }

    /// Move and resize a tracked rectangle to `r` in batch coordinates.
    /// The rectangle rules match `Canvas::rect`. Colors stay as they are
    /// and depth resets to zero, as in a fresh rectangle. A stale handle
    /// or a bad rectangle leaves every vertex unchanged. Setting the
    /// rectangle the batch already has adds no Vulkan upload range.
    pub fn set_rect(&mut self, rect: RectId, r: Rect) -> DrawResult {
        let range = self.rect_range(rect)?;
        check_rect(r)?;
        let (x, y) = (r.origin.x, r.origin.y);
        let right = x + r.size.width;
        let bottom = y + r.size.height;
        let corners = [
            [x, y, 0.],
            [right, y, 0.],
            [right, bottom, 0.],
            [x, y, 0.],
            [right, bottom, 0.],
            [x, bottom, 0.],
        ];
        let unchanged = {
            let fill = self
                .vertices
                .get(range.clone())
                .ok_or(Error::InvalidHandle)?;
            fill.iter()
                .zip(corners)
                .all(|(v, p)| v.position.map(f32::to_bits) == p.map(f32::to_bits))
        };
        if unchanged {
            return Ok(());
        }
        self.mark_upload(range.clone());
        let fill = self.vertices.get_mut(range).ok_or(Error::InvalidHandle)?;
        for (vertex, corner) in fill.iter_mut().zip(corners) {
            vertex.position = corner;
        }
        Ok(())
    }

    /// Recolor every vertex of a tracked rectangle. Positions and depth
    /// stay as they are. A stale handle leaves every vertex unchanged.
    /// Setting the color the rectangle already has adds no Vulkan
    /// upload range.
    pub fn set_color(&mut self, rect: RectId, color: Color) -> DrawResult {
        let range = self.rect_range(rect)?;
        let unchanged = {
            let fill = self
                .vertices
                .get(range.clone())
                .ok_or(Error::InvalidHandle)?;
            fill.iter().all(|v| v.color == color)
        };
        if unchanged {
            return Ok(());
        }
        self.mark_upload(range.clone());
        let fill = self.vertices.get_mut(range).ok_or(Error::InvalidHandle)?;
        for vertex in fill {
            vertex.color = color;
        }
        Ok(())
    }

    /// Shift every vertex of a tracked rectangle by `dx` and `dy` in
    /// batch coordinates. Colors and depth stay as they are. Both
    /// deltas and every shifted coordinate must stay finite. A stale
    /// handle or a bad shift leaves every vertex unchanged. A shift
    /// that lands on the same bits adds no Vulkan upload range.
    pub fn translate(&mut self, rect: RectId, dx: f32, dy: f32) -> DrawResult {
        let range = self.rect_range(rect)?;
        if !dx.is_finite() || !dy.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        let mut moved = [[0.; 3]; 6];
        let mut changed = false;
        let fill = self
            .vertices
            .get(range.clone())
            .ok_or(Error::InvalidHandle)?;
        for (slot, vertex) in moved.iter_mut().zip(fill) {
            let [x, y, z] = vertex.position;
            let next = [x + dx, y + dy, z];
            if !next[0].is_finite() || !next[1].is_finite() {
                return Err(Error::InvalidGeometry);
            }
            if vertex.position.map(f32::to_bits) != next.map(f32::to_bits) {
                changed = true;
            }
            *slot = next;
        }
        if !changed {
            return Ok(());
        }
        self.mark_upload(range.clone());
        let fill = self.vertices.get_mut(range).ok_or(Error::InvalidHandle)?;
        for (vertex, next) in fill.iter_mut().zip(moved) {
            vertex.position = next;
        }
        Ok(())
    }
}

impl Canvas<'_> {
    /// Append one triangle. Every point must be finite. Bad input returns
    /// `InvalidGeometry` and appends nothing.
    pub fn triangle(&mut self, points: [Point; 3], color: Color) -> DrawResult {
        check_points(&points)?;
        self.batch
            .triangle(points.map(|p| Vertex::new([p.x, p.y, 0.], color)))
    }

    /// Append one quad as two triangles. Every point must be finite. Bad
    /// input returns `InvalidGeometry` and appends nothing.
    pub fn quad(&mut self, points: [Point; 4], color: Color) -> DrawResult {
        check_points(&points)?;
        self.batch
            .quad(points.map(|p| Vertex::new([p.x, p.y, 0.], color)))
    }

    #[inline]
    /// Append an axis-aligned rectangle. Width and height must be zero or
    /// positive and both far edges must stay finite. Bad input returns
    /// `InvalidGeometry` and appends nothing.
    pub fn rect(&mut self, r: Rect, color: Color) -> DrawResult {
        check_rect(r)?;
        self.batch
            .rect(r.origin.x, r.origin.y, r.size.width, r.size.height, color)
    }

    /// Track an axis-aligned rectangle for later updates with
    /// `Batch::set_width`, `Batch::set_rect`, `Batch::set_color` and
    /// `Batch::translate`. A zero width rectangle stays valid and later
    /// grows through `set_width`. Invalid input appends nothing and
    /// returns no handle.
    pub fn track_rect(&mut self, r: Rect, color: Color) -> DrawResult<RectId> {
        let key = self.batch.ensure_key()?;
        self.rect(r, color)?;
        self.batch.tracked = self.batch.vertices.len() as u32;
        Ok(RectId(Mark {
            key,
            end: self.batch.tracked,
        }))
    }

    /// Track consecutive rectangles without storing a handle per rectangle.
    /// An invalid rectangle or allocation failure leaves existing geometry,
    /// handles and retention intact. The batch keeps any capacity it gained.
    pub fn track_rects(
        &mut self,
        rects: impl IntoIterator<Item = (Rect, Color)>,
    ) -> DrawResult<RectRun> {
        self.batch.try_append(|batch| {
            let start = batch.vertices.len() as u32;
            for (rect, color) in rects {
                batch.canvas().rect(rect, color)?;
            }
            let key = batch.ensure_key()?;
            let end = batch.vertices.len() as u32;
            if end > start {
                batch.tracked = end;
            }
            Ok(RectRun {
                key,
                start,
                count: (end - start) / 6,
            })
        })
    }

    /// Draw through `transform` until the returned borrow drops. The
    /// transform is not checked here. Each draw checks its transformed
    /// points and appends nothing on bad input.
    pub fn transformed(&mut self, transform: Transform2D) -> Transformed<'_> {
        Transformed {
            batch: self.batch,
            transform,
        }
    }

    /// Draw through a translation until the returned borrow drops. The
    /// offset is not checked here. Each draw checks the result.
    pub fn translated(&mut self, x: f32, y: f32) -> Transformed<'_> {
        self.transformed(Transform2D {
            translation: Point { x, y },
            ..Transform2D::IDENTITY
        })
    }
}

/// Borrowed canvas that applies a transform before each draw.
pub struct Transformed<'a> {
    batch: &'a mut Batch,
    transform: Transform2D,
}

impl Transformed<'_> {
    /// Transform the points and draw one triangle. A non-finite result
    /// returns `InvalidGeometry` and appends nothing.
    pub fn triangle(&mut self, points: [Point; 3], color: Color) -> DrawResult {
        self.batch
            .canvas()
            .triangle(points.map(|p| self.transform.apply(p)), color)
    }

    /// Transform the points and draw one quad. A non-finite result returns
    /// `InvalidGeometry` and appends nothing.
    pub fn quad(&mut self, points: [Point; 4], color: Color) -> DrawResult {
        self.batch
            .canvas()
            .quad(points.map(|p| self.transform.apply(p)), color)
    }

    /// Nest a local transform inside this one until the borrow drops.
    pub fn transformed(&mut self, local: Transform2D) -> Transformed<'_> {
        Transformed {
            batch: self.batch,
            transform: self.transform.compose(local),
        }
    }

    /// Draw a rectangle in local coordinates. The size rules match
    /// `Canvas::rect`. The transform itself stays unchecked at setup.
    /// Overflow or non-finite results fail in the delegated canvas call.
    pub fn rect(&mut self, r: Rect, color: Color) -> DrawResult {
        self.quad(r.checked_corners()?, color)
    }
}

const _: () = {
    assert!(size_of::<Rect>() == 16 && size_of::<Transform2D>() == 24);
    assert!(size_of::<Canvas>() == size_of::<usize>());
    assert!(size_of::<RectRun>() <= 16);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestRng;

    #[test]
    fn handles_follow_the_batch_but_never_recycled_vertices() -> DrawResult {
        let rect = Rect::new(4., 8., 10., 20.);
        let mut a = Batch::default();
        let mut b = Batch::default();
        let first = a.canvas().track_rect(rect, [1; 4])?;
        let keep = a.mark()?;
        b.canvas().track_rect(rect, [2; 4])?;
        assert_eq!(b.set_width(first, 5.), Err(Error::InvalidHandle));
        assert_eq!(b.rewind(keep), Err(Error::InvalidHandle));
        std::mem::swap(&mut a, &mut b);
        b.reserve_triangles(100)?;
        b.canvas().rect(rect, [2; 4])?;
        b.rewind(keep)?;
        b.set_width(first, 5.)?;
        let mut expected = Batch::default();
        expected.rect(4., 8., 5., 20., [1; 4])?;
        assert_eq!(b.vertices(), expected.vertices());
        let removed = b.canvas().track_rect(rect, [3; 4])?;
        b.rewind(keep)?;
        b.canvas().track_rect(rect, [3; 4])?;
        assert_eq!(b.set_width(removed, 2.), Err(Error::InvalidHandle));
        assert_eq!(b.set_width(first, 2.), Err(Error::InvalidHandle));
        let mark = b.mark()?;
        b.clear();
        b.canvas().track_rect(rect, [1; 4])?;
        assert_eq!(b.rewind(mark), Err(Error::InvalidHandle));
        Ok(())
    }

    #[test]
    fn canvas_rejects_bad_geometry_without_appending() -> DrawResult {
        let mut batch = Batch::default();
        batch.rect(0., 0., 4., 4., [255; 4])?;
        let before = batch.vertices().to_vec();
        let point = Point { x: 1., y: 2. };
        for rect in [
            Rect::new(f32::NAN, 0., 1., 1.),
            Rect::new(0., f32::INFINITY, 1., 1.),
            Rect::new(0., 0., -1., 1.),
            Rect::new(0., 0., 1., -1.),
            Rect::new(3e38, 0., 3e38, 1.),
        ] {
            assert_eq!(
                batch.canvas().rect(rect, [255; 4]),
                Err(Error::InvalidGeometry)
            );
            assert_eq!(
                batch.canvas().track_rect(rect, [255; 4]),
                Err(Error::InvalidGeometry)
            );
        }
        let bad = Point { x: f32::NAN, y: 0. };
        assert_eq!(
            batch.canvas().triangle([bad, point, point], [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch.canvas().quad([point, point, point, bad], [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch
                .canvas()
                .translated(f32::INFINITY, 0.)
                .triangle([point, point, point], [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch
                .canvas()
                .translated(0., 0.)
                .rect(Rect::new(0., 0., -2., 1.), [255; 4]),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(batch.vertices(), before.as_slice());
        batch.canvas().rect(Rect::new(0., 0., 0., 4.), [255; 4])?;
        assert_eq!(batch.vertices().len(), before.len() + 6);
        Ok(())
    }

    #[test]
    fn set_width_rejects_bad_widths_and_keeps_the_bar() -> DrawResult {
        let mut batch = Batch::default();
        let bar = batch
            .canvas()
            .track_rect(Rect::new(3e38, 0., 0., 2.), [255; 4])?;
        let before = batch.vertices().to_vec();
        for width in [f32::NAN, f32::INFINITY, -1., 3e38] {
            assert_eq!(batch.set_width(bar, width), Err(Error::InvalidGeometry));
            assert_eq!(batch.vertices(), before.as_slice());
        }
        batch.set_width(bar, 0.)?;
        assert_eq!(batch.vertices(), before.as_slice());
        let mut narrow = Batch::default();
        let keep = narrow
            .canvas()
            .track_rect(Rect::new(0., 0., 0., 2.), [255; 4])?;
        narrow.set_width(keep, 5.)?;
        assert_eq!(narrow.vertices()[1].position[0], 5.);
        narrow.set_width(keep, 0.)?;
        assert_eq!(narrow.vertices()[1].position[0], 0.);
        Ok(())
    }

    #[test]
    fn set_rect_set_color_and_translate_match_a_fresh_rect() -> DrawResult {
        let mut batch = Batch::default();
        let rect = batch
            .canvas()
            .track_rect(Rect::new(4., 8., 10., 20.), [1; 4])?;
        batch.set_rect(rect, Rect::new(1., 2., 3., 4.))?;
        batch.set_color(rect, [9; 4])?;
        batch.translate(rect, 10., 20.)?;
        let mut expected = Batch::default();
        expected.rect(11., 22., 3., 4., [9; 4])?;
        assert_eq!(batch.vertices(), expected.vertices());
        // Zero-size rectangles stay editable, as with set_width.
        let bar = batch
            .canvas()
            .track_rect(Rect::new(0., 0., 0., 2.), [2; 4])?;
        batch.set_rect(bar, Rect::new(5., 5., 0., 0.))?;
        assert_eq!(batch.vertices()[6].position, [5., 5., 0.]);
        batch.set_width(bar, 7.)?;
        assert_eq!(batch.vertices()[7].position, [12., 5., 0.]);
        Ok(())
    }

    #[test]
    fn typed_edits_reject_stale_cross_batch_and_forged_handles() -> DrawResult {
        let rect = Rect::new(4., 8., 10., 20.);
        let mut a = Batch::default();
        let mut b = Batch::default();
        let run = a.canvas().track_rects([(rect, [1; 4]), (rect, [2; 4])])?;
        let keep = a.mark()?;
        b.canvas().track_rect(rect, [3; 4])?;
        let before_a = a.vertices().to_vec();
        let first = run.get(0).ok_or(Error::InvalidHandle)?;
        assert_eq!(run.len(), 2);
        assert_eq!(run.get(2), None);
        assert_eq!(run.get(usize::MAX), None);
        assert_eq!(b.set_rect(first, rect), Err(Error::InvalidHandle));
        assert_eq!(b.set_color(first, [9; 4]), Err(Error::InvalidHandle));
        assert_eq!(b.translate(first, 1., 1.), Err(Error::InvalidHandle));
        assert_eq!(a.vertices(), before_a.as_slice());
        std::mem::swap(&mut a, &mut b);
        // The run followed its batch across the swap.
        b.set_color(first, [9; 4])?;
        assert_eq!(b.vertices()[0].color, [9; 4]);
        assert_eq!(b.vertices()[6].color, [2; 4]);
        b.translate(first, 1., 2.)?;
        assert_eq!(b.vertices()[0].position, [5., 10., 0.]);
        b.set_rect(first, Rect::new(0., 0., 1., 1.))?;
        assert_eq!(b.vertices()[2].position, [1., 1., 0.]);
        let second = run.get(1).ok_or(Error::InvalidHandle)?;
        assert_eq!(Some(second), run.get(1));
        b.set_color(second, [8; 4])?;
        assert_eq!(b.vertices()[6].color, [8; 4]);
        // A rewind past the run followed by a refill to the same length
        // cannot revive it.
        let mid = b.mark()?;
        assert_eq!(mid, keep);
        b.canvas().track_rect(rect, [3; 4])?;
        b.rewind(mid)?;
        b.canvas().track_rects([(rect, [1; 4]), (rect, [2; 4])])?;
        assert_eq!(b.set_color(first, [7; 4]), Err(Error::InvalidHandle));
        assert_eq!(b.set_rect(first, rect), Err(Error::InvalidHandle));
        assert_eq!(b.translate(first, 1., 0.), Err(Error::InvalidHandle));
        assert_eq!(b.set_color(second, [7; 4]), Err(Error::InvalidHandle));
        // Short forged ends fail instead of wrapping or panicking.
        let key = b.ensure_key()?;
        for end in [0, 3, 999] {
            let forged = RectId(Mark { key, end });
            assert_eq!(b.set_color(forged, [7; 4]), Err(Error::InvalidHandle));
            assert_eq!(b.set_rect(forged, rect), Err(Error::InvalidHandle));
            assert_eq!(b.translate(forged, 1., 0.), Err(Error::InvalidHandle));
            assert_eq!(b.set_width(forged, 1.), Err(Error::InvalidHandle));
        }
        Ok(())
    }

    #[test]
    fn random_handle_sequences_never_edit_the_wrong_vertices() -> DrawResult {
        let mut rng = TestRng::new(0xabcd);
        for _ in 0..120 {
            let mut batch = Batch::default();
            // Handle, end offset, invalidated by a removal rule.
            let mut rects: Vec<(RectId, usize, bool)> = Vec::new();
            let mut marks: Vec<(Mark, usize, bool)> = Vec::new();
            for _ in 0..50 {
                let before = batch.vertices().to_vec();
                match rng.below(10) {
                    0 => {
                        batch.clear();
                        for r in rects.iter_mut() {
                            r.2 = true;
                        }
                        for m in marks.iter_mut() {
                            m.2 = true;
                        }
                    }
                    1 => {
                        let n = rng.below(6);
                        batch.truncate_triangles(n);
                        for r in rects.iter_mut() {
                            if n * 3 < r.1 {
                                r.2 = true;
                            }
                        }
                        for m in marks.iter_mut() {
                            if n * 3 < m.1 {
                                m.2 = true;
                            }
                        }
                    }
                    2 => {
                        let mark = batch.mark()?;
                        let end = batch.vertices().len();
                        marks.push((mark, end, false));
                    }
                    3 => {
                        let id = batch
                            .canvas()
                            .track_rect(Rect::new(1., 2., 3., 4.), [7; 4])?;
                        let end = batch.vertices().len();
                        rects.push((id, end, false));
                    }
                    4 => {
                        if !rects.is_empty() {
                            let i = rng.below(rects.len());
                            let (id, end, dead) = rects[i];
                            let width = rng.below(5) as f32;
                            let result = batch.set_width(id, width);
                            if dead {
                                assert_eq!(result, Err(Error::InvalidHandle));
                                assert_eq!(batch.vertices(), before.as_slice());
                            } else if result.is_ok() {
                                assert_eq!(batch.vertices().len(), before.len());
                                let right = before[end - 6].position[0] + width;
                                for (j, (a, c)) in
                                    batch.vertices().iter().zip(before.iter()).enumerate()
                                {
                                    if j >= end - 6 && [1, 2, 4].contains(&(j + 6 - end)) {
                                        assert_eq!(a.position[0], right);
                                        assert_eq!(a.position[1..], c.position[1..]);
                                        assert_eq!(a.color, c.color);
                                    } else {
                                        assert_eq!(a, c);
                                    }
                                }
                            } else {
                                assert_eq!(batch.vertices(), before.as_slice());
                            }
                        }
                    }
                    5 => {
                        if !marks.is_empty() {
                            let i = rng.below(marks.len());
                            let (mark, end, dead) = marks[i];
                            let result = batch.rewind(mark);
                            if dead {
                                assert_eq!(result, Err(Error::InvalidHandle));
                                assert_eq!(batch.vertices(), before.as_slice());
                            } else if result.is_ok() {
                                assert_eq!(batch.vertices().len(), end);
                                assert_eq!(batch.vertices(), before[..end].as_ref());
                                for r in rects.iter_mut() {
                                    if r.1 > end {
                                        r.2 = true;
                                    }
                                }
                            } else {
                                assert_eq!(batch.vertices(), before.as_slice());
                            }
                        }
                    }
                    6 => batch.rect(0., 0., 1., 1., [1; 4])?,
                    7 => batch.retain(),
                    8 => batch.triangle([Vertex::new([9., 9., 9.], [3; 4]); 3])?,
                    _ => batch.canvas().rect(Rect::new(0., 0., 2., 1.), [5; 4])?,
                }
                assert_eq!(batch.vertices().len() % 3, 0);
            }
        }
        Ok(())
    }

    #[test]
    fn rect_run_never_covers_non_rectangle_geometry() -> DrawResult {
        // Repro for the old rect_at flaw. A run of two rectangles, then a
        // triangle, then a third tracked rectangle. No run handle may
        // reach the triangle or the third rectangle.
        let mut batch = Batch::default();
        let run = batch.canvas().track_rects([
            (Rect::new(0., 0., 2., 2.), [1; 4]),
            (Rect::new(4., 0., 2., 2.), [2; 4]),
        ])?;
        let before = batch.mark()?;
        batch.canvas().triangle(
            [
                Point { x: 100., y: 100. },
                Point { x: 110., y: 100. },
                Point { x: 100., y: 110. },
            ],
            [3; 4],
        )?;
        let third = batch
            .canvas()
            .track_rect(Rect::new(8., 0., 2., 2.), [4; 4])?;
        assert_eq!(run.len(), 2);
        assert_eq!(run.get(2), None);
        for index in 0..2 {
            batch.set_color(run.get(index).ok_or(Error::InvalidHandle)?, [9; 4])?;
        }
        assert!(batch.vertices()[..12].iter().all(|v| v.color == [9; 4]));
        assert!(batch.vertices()[12..15].iter().all(|v| v.color == [3; 4]));
        assert!(batch.vertices()[15..].iter().all(|v| v.color == [4; 4]));
        batch.set_color(third, [8; 4])?;
        assert!(batch.vertices()[15..].iter().all(|v| v.color == [8; 4]));
        assert!(batch.vertices()[12..15].iter().all(|v| v.color == [3; 4]));
        // Rewind to before the triangle and refill the same length with
        // rectangles. The old run stays stale and the triangle slots now
        // hold the refill, untouched by the old handles.
        batch.rewind(before)?;
        batch
            .canvas()
            .track_rects([(Rect::new(20., 0., 2., 2.), [5; 4])])?;
        batch.canvas().triangle(
            [
                Point { x: 100., y: 100. },
                Point { x: 110., y: 100. },
                Point { x: 100., y: 110. },
            ],
            [6; 4],
        )?;
        assert_eq!(
            batch.set_color(run.get(0).ok_or(Error::InvalidHandle)?, [7; 4]),
            Err(Error::InvalidHandle)
        );
        assert_eq!(batch.vertices()[12].color, [5; 4]);
        assert!(batch.vertices()[18..].iter().all(|v| v.color == [6; 4]));
        Ok(())
    }

    #[test]
    fn track_rects_failure_rolls_back_everything() -> DrawResult {
        let mut batch = Batch::default();
        let keep = batch
            .canvas()
            .track_rect(Rect::new(1., 1., 2., 2.), [1; 4])?;
        batch.retain();
        assert!(batch.retained());
        let before = batch.vertices().to_vec();
        // One good rectangle, then a bad one, then a good one. Nothing
        // from the run may stay appended on failure.
        let run = [
            (Rect::new(0., 0., 1., 1.), [2; 4]),
            (Rect::new(f32::NAN, 0., 1., 1.), [3; 4]),
            (Rect::new(5., 5., 1., 1.), [4; 4]),
        ];
        assert_eq!(batch.canvas().track_rects(run), Err(Error::InvalidGeometry));
        assert_eq!(batch.vertices(), before.as_slice());
        assert!(batch.retained(), "failed run must keep retention");
        batch.set_color(keep, [9; 4])?;
        assert!(batch.vertices().iter().all(|v| v.color == [9; 4]));
        // An empty run succeeds, appends nothing and yields no handles.
        let empty = batch.canvas().track_rects([] as [(Rect, Color); 0])?;
        assert_eq!(empty.len(), 0);
        assert!(empty.is_empty());
        assert_eq!(empty.get(0), None);
        assert_eq!(batch.vertices().len(), before.len());
        batch.set_width(keep, 4.)?;
        assert_eq!(batch.vertices()[1].position[0], 5.);
        Ok(())
    }

    #[test]
    fn typed_edits_fail_atomically_on_bad_geometry() -> DrawResult {
        let mut batch = Batch::default();
        let rect = batch
            .canvas()
            .track_rect(Rect::new(3e38, 3e38, 0., 2.), [255; 4])?;
        let before = batch.vertices().to_vec();
        for bad in [
            Rect::new(f32::NAN, 0., 1., 1.),
            Rect::new(0., f32::INFINITY, 1., 1.),
            Rect::new(0., 0., -1., 1.),
            Rect::new(0., 0., 1., -1.),
            Rect::new(3e38, 0., 3e38, 1.),
        ] {
            assert_eq!(batch.set_rect(rect, bad), Err(Error::InvalidGeometry));
            assert_eq!(batch.vertices(), before.as_slice());
        }
        for (dx, dy) in [(f32::NAN, 0.), (0., f32::INFINITY), (3e38, 0.), (0., 3e38)] {
            assert_eq!(batch.translate(rect, dx, dy), Err(Error::InvalidGeometry));
            assert_eq!(batch.vertices(), before.as_slice());
        }
        batch.translate(rect, 0., 0.)?;
        batch.set_color(rect, [255; 4])?;
        batch.set_rect(rect, Rect::new(3e38, 3e38, 0., 2.))?;
        batch.set_width(rect, 0.)?;
        assert_eq!(batch.vertices(), before.as_slice());
        Ok(())
    }

    #[test]
    fn typed_edits_see_raw_vertex_edits() -> DrawResult {
        let mut batch = Batch::default();
        let rect = batch
            .canvas()
            .track_rect(Rect::new(4., 8., 10., 20.), [1; 4])?;
        {
            let vertices = batch.edit(0..6).ok_or(Error::InvalidHandle)?;
            vertices[0].position = [100., 100., 7.];
            vertices[1].color = [5; 4];
        }
        // Translate shifts the vertices as the raw edit left them.
        batch.translate(rect, 1., 2.)?;
        assert_eq!(batch.vertices()[0].position, [101., 102., 7.]);
        assert_eq!(batch.vertices()[1].color, [5; 4]);
        // Set color covers every vertex of the rectangle.
        batch.set_color(rect, [9; 4])?;
        assert!(batch.vertices().iter().all(|v| v.color == [9; 4]));
        // Set rect restores the six corners and zero depth, keeping color.
        batch.set_rect(rect, Rect::new(0., 0., 2., 3.))?;
        let mut expected = Batch::default();
        expected.rect(0., 0., 2., 3., [9; 4])?;
        assert_eq!(batch.vertices(), expected.vertices());
        Ok(())
    }

    #[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "window"))]
    #[test]
    fn vulkan_journal_skips_noops_and_failed_edits() -> DrawResult {
        let mut batch = Batch::default();
        let first = batch
            .canvas()
            .track_rect(Rect::new(0., 0., 2., 2.), [1; 4])?;
        let second = batch
            .canvas()
            .track_rect(Rect::new(4., 0., 2., 2.), [2; 4])?;
        let third = batch
            .canvas()
            .track_rect(Rect::new(8., 0., 2., 2.), [3; 4])?;
        batch.retain();
        let version = |b: &Batch| b.upload.version();
        let floor = |b: &Batch| b.upload.floor();
        let v0 = version(&batch);
        batch.set_color(first, [1; 4])?;
        batch.set_rect(first, Rect::new(0., 0., 2., 2.))?;
        batch.translate(first, 0., 0.)?;
        assert_eq!(version(&batch), v0, "no-op edits bumped the journal");
        assert_eq!(
            batch.set_rect(first, Rect::new(0., 0., -1., 2.)),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(
            batch.translate(first, f32::NAN, 0.),
            Err(Error::InvalidGeometry)
        );
        assert_eq!(version(&batch), v0, "failed edits bumped the journal");
        batch.set_color(first, [9; 4])?;
        assert_eq!(version(&batch), v0 + 1);
        assert_eq!(batch.upload.edits()[0], 0..6);
        batch.set_color(second, [9; 4])?;
        batch.set_color(third, [9; 4])?;
        // Three contiguous ranges collapse into one span, so the floor
        // stays and an image holding only the first edit copies the span.
        assert_eq!(batch.upload.edits(), [0..18, 0..0]);
        assert_eq!(floor(&batch), v0);
        Ok(())
    }

    #[test]
    fn contains_is_half_open_and_shared_edges_hit_one_neighbor() {
        let left = Rect::new(10., 20., 30., 40.);
        let right = Rect::new(40., 20., 30., 40.);
        let below = Rect::new(10., 60., 30., 40.);
        let at = |x, y| Point { x, y };
        // Origin edges and interior are inside.
        assert!(left.contains(at(10., 20.)));
        assert!(left.contains(at(39.5, 59.5)));
        // Far edges are outside; the shared edge belongs to the
        // neighbor that starts there, never to both.
        assert!(!left.contains(at(40., 40.)));
        assert!(right.contains(at(40., 40.)));
        assert!(!left.contains(at(25., 60.)));
        assert!(below.contains(at(25., 60.)));
        assert!(!left.contains(at(40., 60.)));
        assert!(!left.contains(at(9.5, 40.)));
        assert!(!left.contains(at(25., 19.5)));
        // A tiling: every grid point, edges included, hits one cell.
        let cells: Vec<Rect> = (0..4)
            .flat_map(|row| {
                (0..4).map(move |col| Rect::new(col as f32 * 8., row as f32 * 8., 8., 8.))
            })
            .collect();
        for gy in 0..=32 {
            for gx in 0..=32 {
                let hits = cells
                    .iter()
                    .filter(|cell| cell.contains(at(gx as f32, gy as f32)))
                    .count();
                let expected = usize::from(gx < 32 && gy < 32);
                assert_eq!(hits, expected, "point ({gx}, {gy})");
            }
        }
    }

    #[test]
    fn contains_empty_and_non_finite_rectangles_hit_nothing() {
        let at = |x, y| Point { x, y };
        // Zero and negative extents are empty, never normalized.
        for rect in [
            Rect::new(10., 20., 0., 40.),
            Rect::new(10., 20., 30., 0.),
            Rect::new(10., 20., -30., 40.),
            Rect::new(10., 20., 30., -40.),
            Rect::new(10., 20., -0., -0.),
        ] {
            assert!(!rect.contains(at(10., 20.)), "{rect:?}");
            assert!(!rect.contains(at(0., 0.)), "{rect:?}");
        }
        let rect = Rect::new(10., 20., 30., 40.);
        for point in [
            at(f32::NAN, 40.),
            at(25., f32::NAN),
            at(f32::INFINITY, 40.),
            at(25., f32::NEG_INFINITY),
        ] {
            assert!(!rect.contains(point), "{point:?}");
        }
        for rect in [
            Rect::new(f32::NAN, 20., 30., 40.),
            Rect::new(10., 20., f32::NAN, 40.),
            Rect::new(f32::INFINITY, 20., 30., 40.),
            // Origin plus extent is NaN here, so nothing is inside.
            Rect::new(f32::NEG_INFINITY, 20., f32::INFINITY, 40.),
        ] {
            assert!(!rect.contains(at(25., 40.)), "{rect:?}");
        }
        // An infinite extent, written or reached by overflow, reaches
        // every finite point past the origin and no infinite point.
        for rect in [
            Rect::new(10., 20., f32::INFINITY, 40.),
            Rect::new(3e38, 20., 3e38, 40.),
        ] {
            let x = if rect.origin.x > 100. { 3.1e38 } else { 1e30 };
            assert!(rect.contains(at(x, 40.)), "{rect:?}");
            assert!(!rect.contains(at(f32::INFINITY, 40.)), "{rect:?}");
            assert!(!rect.contains(at(9., 40.)), "{rect:?}");
        }
    }

    #[test]
    fn contains_matches_an_exact_oracle_on_seeded_values() {
        // Multiples of 0.25 in a small range keep every sum exact in
        // both f32 and f64, so the f64 interval oracle below is
        // independent of the implementation's arithmetic.
        let mut rng = TestRng::new(0xc1_5eed);
        let quarter = |rng: &mut TestRng| (rng.below(161) as f32 - 80.) * 0.25;
        for _ in 0..20_000 {
            let rect = Rect::new(
                quarter(&mut rng),
                quarter(&mut rng),
                quarter(&mut rng),
                quarter(&mut rng),
            );
            let point = Point {
                x: quarter(&mut rng),
                y: quarter(&mut rng),
            };
            let oracle = |origin: f32, extent: f32, value: f32| {
                let (origin, extent, value) =
                    (f64::from(origin), f64::from(extent), f64::from(value));
                value >= origin && value < origin + extent
            };
            let expected = oracle(rect.origin.x, rect.size.width, point.x)
                && oracle(rect.origin.y, rect.size.height, point.y);
            assert_eq!(rect.contains(point), expected, "{rect:?} {point:?}");
        }
    }

    #[test]
    fn local_transform_does_not_escape_its_borrow() -> DrawResult {
        let mut scene = crate::Scene::default();
        let mut canvas = scene.canvas();
        let r = Rect::new(1., 2., 3., 4.);
        let turn = Transform2D {
            x_axis: Point { x: 0., y: 1. },
            y_axis: Point { x: -1., y: 0. },
            translation: Point::default(),
        };
        canvas
            .translated(10., 20.)
            .transformed(turn)
            .rect(r, [255; 4])?;
        canvas.rect(r, [0; 4])?;
        let v = scene.overlay.vertices();
        assert_eq!(v[0].position, [8., 21., 0.]);
        assert_eq!(v[2].position, [4., 24., 0.]);
        assert_eq!(v[6].position, [1., 2., 0.]);
        Ok(())
    }
}
