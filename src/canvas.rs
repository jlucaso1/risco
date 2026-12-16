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

/// Pixel-space drawing over a batch. Coordinates use pixels with positive
/// Y down when the batch goes to a flat layer. Canvas calls validate
/// points and rectangle sizes here, then delegate to the raw batch
/// appends. The raw batch calls store values as given in every build.
pub struct Canvas<'a> {
    batch: &'a mut Batch,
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

    /// Update the right edge of an axis-aligned rectangle in batch coordinates.
    /// Width uses the batch coordinate unit and must be finite and
    /// non-negative. Zero keeps the useful degenerate bar from `track_rect`.
    /// A bad width or a stale handle leaves every vertex unchanged.
    #[inline]
    pub fn set_width(&mut self, rect: RectId, width: f32) -> DrawResult {
        let Mark { key, end } = rect.0;
        if self.key != Some(key) {
            return Err(Error::InvalidHandle);
        }
        if width < 0. {
            return Err(Error::InvalidGeometry);
        }
        let end = end as usize;
        // A live RectId comes from track_rect on this batch, so its end
        // covers at least the six rectangle vertices.
        let start = end - 6;
        let fill = self
            .vertices
            .get_mut(start..end)
            .ok_or(Error::InvalidHandle)?;
        let right = fill[0].position[0] + width;
        // A NaN or infinite width lands here as a non-finite right edge.
        // Validate before marking or writing. A failed update must not
        // mark a Vulkan upload revision for vertices that stay unchanged.
        if !right.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        #[cfg(all(target_os = "linux", feature = "vulkan"))]
        if self.retained.is_some() {
            self.upload.mark(start..end);
        }
        // B and both copies of C form the right edge in ABC, ACD order.
        for i in [1, 2, 4] {
            fill[i].position[0] = right;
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

    /// Track an axis-aligned rectangle for later updates with Batch::set_width.
    /// A zero width rectangle stays valid and later grows through
    /// `set_width`. Invalid input appends nothing and returns no handle.
    pub fn track_rect(&mut self, r: Rect, color: Color) -> DrawResult<RectId> {
        let key = self.batch.ensure_key()?;
        self.rect(r, color)?;
        self.batch.tracked = self.batch.vertices.len() as u32;
        Ok(RectId(Mark {
            key,
            end: self.batch.tracked,
        }))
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
};

#[cfg(test)]
mod tests {
    use super::*;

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
